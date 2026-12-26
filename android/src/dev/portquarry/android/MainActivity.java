package dev.portquarry.android;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.IntentFilter;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.InsetDrawable;
import android.graphics.drawable.LayerDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.provider.OpenableColumns;
import android.provider.DocumentsContract;
import android.text.InputType;
import android.util.Log;
import android.view.Gravity;
import android.view.ContextThemeWrapper;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageButton;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Locale;
import java.util.UUID;

public final class MainActivity extends Activity {
    private static final String TAG = "PortQuarry";
    private static final int OPEN_ARCHIVE = 1;
    private static final int OPEN_IPA = 2;
    private static final int ADD_IPA = 3;
    private static final int EXPORT_LOG = 4;
    private static final int EXPORT_ALL = 9;
    private static final int IMPORT_ALL = 10;
    private static final String FIRMWARE_KEY = "firmware";
    private static final String NETWORK_KEY = "guestNetwork";
    private static final String WINDOW_SERVER_KEY = "uikitWindowServer";
    private static final String SAFARI_ADDRESS = "safariAddress";
    private static final String APPEARANCE_KEY = "appearance";
    private static final String APPEARANCE_SYSTEM = "system";
    private static final String APPEARANCE_LIGHT = "light";
    private static final String APPEARANCE_DARK = "dark";
    private static final int PIXEL_WIDTH = 640;
    private static final int PIXEL_HEIGHT = 960;
    static final int GUEST_WIDTH = 320;
    static final int GUEST_HEIGHT = 480;
    // The palette for the chosen appearance. applyPalette() sets these before any view uses them.
    private boolean darkAppearance;
    private int BACKGROUND;
    private int SURFACE;
    private int SCREEN;
    private int EDGE;
    private int TEXT;
    private int MUTED;
    private int ACCENT;
    private int ERROR;
    private int RIPPLE;
    private int ICON_RIPPLE;
    private int ICON;
    private int WARNING;
    private static final int TOP_BEZEL = 48;
    private static final int BOTTOM_BEZEL = 70;
    private static final long FRAME_INTERVAL_NS = 1_000_000_000L / 60;
    // "adb shell setprop log.tag.PortQuarryTouch VERBOSE" logs touches and changed frames from the next resume.
    private static final String TOUCH_TAG = "PortQuarryTouch";

    private final HandlerThread guestThread = new HandlerThread("PortQuarry guest");
    private final Runnable tick = this::renderNext;
    private final Runnable checkDownload = this::checkFirmwareDownload;
    private final Handler main = new Handler(android.os.Looper.getMainLooper());
    private final Object frameLock = new Object();
    private int[] renderPixels = new int[PIXEL_WIDTH * PIXEL_HEIGHT];
    private int[] presentPixels = new int[PIXEL_WIDTH * PIXEL_HEIGHT];
    private boolean framePending;
    private boolean firstFramePending;
    private long frameDeadline;
    private Handler worker;
    private CameraFeed camera;
    private MotionFeed motion;
    /** Passes the battery to the guest's status bar. The first report arrives on registering. */
    private final BroadcastReceiver battery = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            int level = intent.getIntExtra(android.os.BatteryManager.EXTRA_LEVEL, -1);
            int scale = intent.getIntExtra(android.os.BatteryManager.EXTRA_SCALE, -1);
            int status = intent.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1);
            int plugged = intent.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, 0);
            if (level < 0 || scale <= 0) return;
            // 0 unplugged, 1 charging, 2 full on external power, as iOS 6's status bar has them.
            int state = plugged == 0 ? 0 : status == android.os.BatteryManager.BATTERY_STATUS_FULL ? 2 : 1;
            NativeRuntime.nativeBattery(Math.round(level * 100f / scale), state);
        }
    };
    private SharedPreferences preferences;
    private FirmwareDownload firmwareDownload;
    private ScreenView screen;
    private BootView bootView;
    /** The logo replaces the placeholder while the VM starts. */
    private boolean booting;
    /** The logo is growing and fading into the first frame. */
    private boolean bootRevealing;
    private LinearLayout placeholder;
    private TextView placeholderTitle;
    private TextView placeholderDetails;
    private Button placeholderAction;
    private LinearLayout firmwareChoices;
    private Button cancelDownload;
    private ProgressBar progress;
    private ImageButton homeButton;
    private ImageButton settingsButton;
    private boolean foreground;
    private boolean guestOpen;
    /** Worker thread. The blocked network attempts seen so far, and whether the user was told, once per launch. */
    private static long blockedNetworkAttempts;
    private static boolean toldAboutNetwork;
    /** Whether the open guest is the Home screen; read and written on the guest thread. */
    private boolean homeRunning;
    private boolean busy;
    private boolean waitingForDownload;
    private boolean destroyed;
    private boolean running;
    /** Whether the iOS 6 app in front turned off its idle timer; read and written on the guest thread. */
    private boolean guestWantsScreenOn;
    /** Why the screen stays on, read and written on the UI thread. */
    private boolean screenOnForDownload;
    private boolean screenOnForGuest;
    private boolean screenOnForTransfer;

    @Override
    public void onCreate(Bundle state) {
        preferences = getSharedPreferences("portquarry", MODE_PRIVATE);
        boolean dark = resolveDarkAppearance(appearancePreference());
        applyPalette(dark);
        setTheme(themeFor(dark));
        super.onCreate(state);
        NativeRuntime.nativeSetWindowServer(preferences.getBoolean(WINDOW_SERVER_KEY, true));
        File crashReport = DiagnosticLog.startCrashRecord(this, diagnosticDetails());
        if (preferences.getBoolean(DiagnosticLog.ENABLED_KEY, false)) DiagnosticLog.start(this, diagnosticDetails());
        if (crashReport != null) offerCrashReport();
        // For checking the crash record on a device: --es pq_crash_test panic, or signal.
        String crashTest = getIntent().getStringExtra("pq_crash_test");
        if (crashTest != null) {
            new Handler(getMainLooper()).postDelayed(() -> NativeRuntime.nativeCrashTest(crashTest), 10_000);
        }
        firmwareDownload = new FirmwareDownload(this, preferences);
        guestThread.start();
        worker = new Handler(guestThread.getLooper());
        camera = new CameraFeed(this, worker);
        motion = new MotionFeed(this, worker);
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(battery, new IntentFilter(Intent.ACTION_BATTERY_CHANGED), null, worker,
                    Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(battery, new IntentFilter(Intent.ACTION_BATTERY_CHANGED), null, worker);
        }
        buildMainLayout();
        updateControls("");
        worker.post(this::pruneUnusedFirmware);
        if (firmwareDownload.active()) checkFirmwareDownload();
        else if (firmwareRoot() != null) openHome();
    }

    /** Builds the phone and display for the current palette. Also used after changing the appearance. */
    private void buildMainLayout() {
        FrameLayout layout = new FrameLayout(this);
        layout.setBackgroundColor(BACKGROUND);
        layout.setPadding(dp(10), dp(8), dp(10), dp(8));
        if (Build.VERSION.SDK_INT >= 30) {
            layout.setOnApplyWindowInsetsListener((view, windowInsets) -> {
                android.graphics.Insets bars = windowInsets.getInsets(WindowInsets.Type.systemBars()
                    | WindowInsets.Type.displayCutout());
                view.setPadding(dp(10) + bars.left, dp(8) + bars.top,
                    dp(10) + bars.right, dp(8) + bars.bottom);
                return windowInsets;
            });
        } else {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
        }
        layout.addView(makePhone(), new FrameLayout.LayoutParams(-2, -2, Gravity.CENTER));
        setContentView(layout);
        if (Build.VERSION.SDK_INT >= 30 && getWindow().getInsetsController() != null) {
            getWindow().getInsetsController().hide(WindowInsets.Type.statusBars());
        }
    }

    private LinearLayout makePhone() {
        LinearLayout phone = new PhoneLayout();
        phone.setOrientation(LinearLayout.VERTICAL);
        GradientDrawable rim = darkAppearance
            ? gradient(GradientDrawable.Orientation.TL_BR, 25, 0xffcbd0d8, 0xff4c5059, 0xff8e959e)
            : gradient(GradientDrawable.Orientation.TL_BR, 25, 0xfff7f8fa, 0xff989ea9, 0xffd7dbe2);
        GradientDrawable glass = darkAppearance
            ? gradient(GradientDrawable.Orientation.TOP_BOTTOM, 23, 0xff222329, 0xff090a0d, 0xff16171b)
            : gradient(GradientDrawable.Orientation.TOP_BOTTOM, 23, 0xfffbfcfd, 0xffe0e2e8, 0xfff4f5f7);
        LayerDrawable shell = new LayerDrawable(new Drawable[] {rim, glass});
        shell.setLayerInset(1, dp(2), dp(2), dp(2), dp(2));
        phone.setBackground(shell);
        phone.setPadding(dp(11), dp(3), dp(11), dp(3));
        phone.setElevation(dp(10));

        FrameLayout bezel = new FrameLayout(this);
        View speaker = new View(this);
        speaker.setBackground(darkAppearance
            ? surface(0xff08090b, 3, 0xff373940) : surface(0xffd4d7de, 3, 0xffa9aeba));
        bezel.addView(speaker, new FrameLayout.LayoutParams(dp(46), dp(5), Gravity.CENTER));
        View camera = new View(this);
        camera.setBackground(darkAppearance
            ? surface(0xff202933, 4, 0xff363c46) : surface(0xff1e2732, 4, 0xffc2c7d0));
        camera.setTranslationX(-dp(41));
        bezel.addView(camera, new FrameLayout.LayoutParams(dp(6), dp(6), Gravity.CENTER));
        settingsButton = iconButton("PortQuarry settings", QuarryIcon.Shape.SETTINGS, 11,
            darkAppearance ? surface(0xff24262c, 10, 0xff34363f) : surface(0xffffffff, 10, 0xffc3c8d2),
            ICON, view -> showSettings());
        bezel.addView(settingsButton, new FrameLayout.LayoutParams(dp(44), dp(44), Gravity.END | Gravity.CENTER_VERTICAL));
        phone.addView(bezel, new LinearLayout.LayoutParams(-1, dp(TOP_BEZEL)));

        FrameLayout stage = new FrameLayout(this);
        stage.setBackgroundColor(SCREEN);
        screen = new ScreenView();
        stage.addView(screen, new FrameLayout.LayoutParams(-1, -1));
        stage.addView(makePlaceholder(), new FrameLayout.LayoutParams(-1, -1));
        bootView = new BootView(this);
        stage.addView(bootView, new FrameLayout.LayoutParams(-1, -1));
        phone.addView(stage, new LinearLayout.LayoutParams(-1, 0, 1));

        FrameLayout chin = new FrameLayout(this);
        GradientDrawable round = darkAppearance
            ? gradient(GradientDrawable.Orientation.TOP_BOTTOM, 28, 0xff07080a, 0xff252831)
            : gradient(GradientDrawable.Orientation.TOP_BOTTOM, 28, 0xfffcfcfd, 0xffcfd3da);
        round.setStroke(dp(1), darkAppearance ? 0xff474b55 : 0xffa8aeba);
        homeButton = iconButton("Home", QuarryIcon.Shape.HOME, 15, round,
            darkAppearance ? 0xffd1d5dd : 0xff4b505b, view -> returnHome());
        chin.addView(homeButton, new FrameLayout.LayoutParams(dp(54), dp(54), Gravity.CENTER));
        phone.addView(chin, new LinearLayout.LayoutParams(-1, dp(BOTTOM_BEZEL)));
        return phone;
    }

    private LinearLayout makePlaceholder() {
        placeholder = new LinearLayout(this);
        placeholder.setOrientation(LinearLayout.VERTICAL);
        placeholder.setGravity(Gravity.CENTER);
        placeholder.setBackgroundColor(SCREEN);
        placeholder.setPadding(dp(24), dp(10), dp(24), dp(10));
        View device = new View(this);
        device.setBackground(icon(QuarryIcon.Shape.DEVICE, ACCENT, 36));
        placeholder.addView(device, new LinearLayout.LayoutParams(dp(36), dp(36)));

        placeholderTitle = text(22, TEXT, true);
        placeholderTitle.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams titlePosition = new LinearLayout.LayoutParams(-1, -2);
        titlePosition.topMargin = dp(12);
        placeholder.addView(placeholderTitle, titlePosition);

        placeholderDetails = text(14, MUTED, false);
        placeholderDetails.setGravity(Gravity.CENTER);
        placeholderDetails.setLineSpacing(dp(3), 1f);
        placeholderDetails.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        LinearLayout.LayoutParams detailsPosition = new LinearLayout.LayoutParams(-1, -2);
        detailsPosition.topMargin = dp(6);
        placeholder.addView(placeholderDetails, detailsPosition);

        firmwareChoices = new LinearLayout(this);
        firmwareChoices.setOrientation(LinearLayout.VERTICAL);
        firmwareChoices.setGravity(Gravity.CENTER_HORIZONTAL);
        addAction(firmwareChoices, "Download iOS 6.0", null, view -> downloadFirmware());
        addAction(firmwareChoices, "Choose File", QuarryIcon.Shape.FOLDER, view -> pickArchive());
        addAction(firmwareChoices, "Copy Link", null, view -> copyLink("iOS 6 firmware", FirmwareDownload.SOURCE));
        addAction(firmwareChoices, "Open in Browser", null, view -> openLink(FirmwareDownload.SOURCE));
        placeholder.addView(firmwareChoices, new LinearLayout.LayoutParams(-1, -2));

        placeholderAction = action("Open iOS 6", null, view -> openHome());
        placeholderAction.setPadding(dp(20), 0, dp(20), 0);
        LinearLayout.LayoutParams buttonPosition = new LinearLayout.LayoutParams(-2, dp(48));
        buttonPosition.topMargin = dp(18);
        placeholder.addView(placeholderAction, buttonPosition);

        progress = new ProgressBar(this);
        progress.setIndeterminateTintList(ColorStateList.valueOf(ACCENT));
        LinearLayout.LayoutParams progressPosition = new LinearLayout.LayoutParams(dp(30), dp(30));
        progressPosition.topMargin = dp(15);
        placeholder.addView(progress, progressPosition);
        cancelDownload = addAction(placeholder, "Cancel Download", null, view -> {
            main.removeCallbacks(checkDownload);
            keepScreenOnForDownload(false);
            firmwareDownload.clear();
            waitingForDownload = false;
            busy = false;
            updateControls("");
        });
        return placeholder;
    }

    private TextView text(float size, int color, boolean medium) {
        TextView view = new TextView(this);
        view.setTextSize(size);
        view.setTextColor(color);
        view.setFontFeatureSettings("kern");
        if (medium) view.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        return view;
    }

    private Button action(String title, QuarryIcon.Shape shape, View.OnClickListener click) {
        Button button = new Button(this);
        button.setText(title);
        button.setAllCaps(false);
        button.setTextSize(14);
        button.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        button.setGravity(Gravity.CENTER);
        button.setMinWidth(0);
        button.setMinimumWidth(0);
        button.setMinHeight(0);
        button.setMinimumHeight(0);
        button.setPadding(dp(12), 0, dp(12), 0);
        button.setStateListAnimator(null);
        button.setTextColor(TEXT);
        button.setBackground(new RippleDrawable(ColorStateList.valueOf(RIPPLE), surface(SURFACE, 10, EDGE), null));
        if (shape != null) {
            button.setCompoundDrawablePadding(dp(8));
            button.setCompoundDrawablesRelative(icon(shape, ACCENT, 16), null, null, null);
        }
        button.setOnClickListener(click);
        return button;
    }

    private ImageButton iconButton(String description, QuarryIcon.Shape shape, int padding,
            Drawable background, int iconColor, View.OnClickListener click) {
        ImageButton button = new ImageButton(this);
        button.setContentDescription(description);
        button.setImageDrawable(new QuarryIcon(shape, iconColor));
        button.setScaleType(ImageView.ScaleType.FIT_CENTER);
        button.setBackground(new RippleDrawable(ColorStateList.valueOf(ICON_RIPPLE), background, null));
        button.setPadding(dp(padding), dp(padding), dp(padding), dp(padding));
        button.setOnClickListener(click);
        return button;
    }

    private QuarryIcon icon(QuarryIcon.Shape shape, int color, int size) {
        QuarryIcon icon = new QuarryIcon(shape, color);
        icon.setBounds(0, 0, dp(size), dp(size));
        return icon;
    }

    private GradientDrawable gradient(GradientDrawable.Orientation direction, int radius, int... colors) {
        GradientDrawable drawable = new GradientDrawable(direction, colors);
        drawable.setCornerRadius(dp(radius));
        return drawable;
    }

    private GradientDrawable surface(int fill, int radius, int stroke) {
        GradientDrawable drawable = new GradientDrawable();
        drawable.setColor(fill);
        drawable.setCornerRadius(dp(radius));
        if (stroke != 0) drawable.setStroke(dp(1), stroke);
        return drawable;
    }

    private void showSettings() {
        if (busy) return;
        screen.cancelTouch();
        boolean ready = firmwareRoot() != null;
        LinearLayout panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setPadding(dp(22), dp(8), dp(22), dp(6));
        TextView firmware = text(15, TEXT, true);
        firmware.setText("Firmware");
        panel.addView(firmware);
        TextView version = text(13, MUTED, false);
        version.setText(ready ? "iPhone 4 · iOS 6.0" : "No firmware installed");
        LinearLayout.LayoutParams versionPosition = new LinearLayout.LayoutParams(-1, -2);
        versionPosition.topMargin = dp(3);
        panel.addView(version, versionPosition);
        File installed = firmwareRoot();
        boolean outdated = installed != null
            && !new File(installed, "System/Library/TextInput/TextInput_ja.bundle").isDirectory();
        if (outdated) {
            // Firmware installed before 0.5.34 left out the keyboards for languages other than
            // English and Chinese (and before 0.5.33 Chinese too, which iOS 6 needs to type at all
            // once its language is Chinese). The Japanese keyboard is one of those newly kept.
            TextView keyboards = text(13, WARNING, false);
            keyboards.setText("Installed by an older PortQuarry without the keyboards for other languages. "
                + "They type English instead, and installs from before 0.5.33 can't type at all with iOS 6 "
                + "set to Chinese. Tap Reinstall iOS 6.0 below to add them; your data and apps stay.");
            LinearLayout.LayoutParams keyboardsPosition = new LinearLayout.LayoutParams(-1, -2);
            keyboardsPosition.topMargin = dp(6);
            panel.addView(keyboards, keyboardsPosition);
        }

        ScrollView scroll = new ScrollView(this);
        scroll.addView(panel);
        AlertDialog dialog = dialogBuilder()
            .setTitle("PortQuarry Settings")
            .setView(scroll)
            .setPositiveButton("Done", null)
            .create();
        addHeading(panel, "Appearance");
        addAction(panel, "Appearance · " + appearanceLabel(), null, view -> chooseAppearance(dialog));
        TextView appearanceDetails = text(13, MUTED, false);
        appearanceDetails.setText("Follow System uses this device's appearance. White mode shows a white boot "
            + "screen with a black Apple logo and a light Home button; Black mode shows a black boot screen with "
            + "a white Apple logo.");
        panel.addView(appearanceDetails, new LinearLayout.LayoutParams(-1, -2));
        if (!ready) {
            addAction(panel, "Download iOS 6.0", null, view -> {
                dialog.dismiss();
                downloadFirmware();
            });
            addAction(panel, "Copy Link", null, view -> copyLink("iOS 6 firmware", FirmwareDownload.SOURCE));
            addAction(panel, "Open in Browser", null, view -> openLink(FirmwareDownload.SOURCE));
        }
        if (ready) {
            Button reinstall = addAction(panel, "Reinstall iOS 6.0…", null, view -> {
                dialog.dismiss();
                confirmReinstall();
            });
            if (outdated) {
                // Firmware from an older PortQuarry lacks parts; then this is the way to fix it.
                reinstall.setTextColor(0xFFFFFFFF);
                reinstall.setBackground(new RippleDrawable(ColorStateList.valueOf(0x3fffffff), surface(ACCENT, 10, 0), null));
            }
        }
        addAction(panel, ready ? "Replace Firmware from a File…" : "Choose File",
            QuarryIcon.Shape.FOLDER, view -> {
                dialog.dismiss();
                pickArchive();
            });
        if (ready) {
            addAction(panel, "Add App to Home…", QuarryIcon.Shape.FOLDER, view -> {
                dialog.dismiss();
                pickArchive(ADD_IPA);
            });
            addAction(panel, "Open IPA…", QuarryIcon.Shape.FOLDER, view -> {
                dialog.dismiss();
                pickArchive(OPEN_IPA);
            });
            addAction(panel, "Restart iOS 6", null, view -> {
                dialog.dismiss();
                openHome();
            });
            addAction(panel, "Settings", null, view -> {
                dialog.dismiss();
                openSystemApp("Settings", "com.apple.Preferences", null);
            });
            addAction(panel, "Safari", null, view -> {
                dialog.dismiss();
                openSafari();
            });
            addAction(panel, "Photos", null, view -> {
                dialog.dismiss();
                openSystemApp("Photos", "com.apple.mobileslideshow", null);
            });
            android.widget.Switch network = new android.widget.Switch(themedContext());
            network.setText("Guest network access");
            network.setTextColor(TEXT);
            network.setMinHeight(dp(48));
            network.setChecked(preferences.getBoolean(NETWORK_KEY, false));
            network.setOnCheckedChangeListener((button, checked) -> {
                preferences.edit().putBoolean(NETWORK_KEY, checked).apply();
                // The running guest follows at once; the guest lives on the worker thread.
                worker.post(() -> NativeRuntime.nativeSetNetwork(checked));
            });
            panel.addView(network, new LinearLayout.LayoutParams(-1, -2));
            android.widget.Switch windowServer = new android.widget.Switch(themedContext());
            windowServer.setText("Window server rendering");
            windowServer.setTextColor(TEXT);
            windowServer.setMinHeight(dp(48));
            windowServer.setChecked(preferences.getBoolean(WINDOW_SERVER_KEY, true));
            windowServer.setOnCheckedChangeListener((button, checked) -> {
                preferences.edit().putBoolean(WINDOW_SERVER_KEY, checked).apply();
                NativeRuntime.nativeSetWindowServer(checked);
            });
            panel.addView(windowServer, new LinearLayout.LayoutParams(-1, -2));
        }
        if (firmwareRoot() != null) {
            addHeading(panel, "Guest files");
            addAction(panel, "Firmware (Read Only)", null, v -> new GuestFiles("/firmware", false));
            addAction(panel, "Guest Data", null, v -> new GuestFiles("/data", false));
            addHeading(panel, "Move to another device");
            addAction(panel, "Export All Records…", QuarryIcon.Shape.FOLDER, view -> {
                dialog.dismiss();
                chooseBackupDestination();
            });
            addAction(panel, "Import All Records…", QuarryIcon.Shape.FOLDER, view -> {
                dialog.dismiss();
                confirmImportAll();
            });
            TextView transferDetails = text(13, MUTED, false);
            transferDetails.setText("One file with every iOS 6 record — notes, contacts, photos, messages, "
                + "Safari and app data — plus your imported apps. Firmware is not included. Importing "
                + "replaces all current records and imported apps on this device. Keep the backup file "
                + "somewhere safe; it may contain personal data.");
            panel.addView(transferDetails, new LinearLayout.LayoutParams(-1, -2));
        }
        addHeading(panel, "Your apps");
        for (File application : importedApplications()) {
            String name = application.getName().replaceFirst("(?i)\\.ipa$", "");
            addAction(panel, name, null, view -> showAppDetails(dialog, application, name));
        }
        addAction(panel, "BuzzBee", null, view -> showAppDetails(dialog, null, "BuzzBee"));
        addHeading(panel, "Diagnostic log");
        android.widget.Switch record = new android.widget.Switch(themedContext());
        record.setText("Record diagnostic log");
        record.setTextColor(TEXT);
        record.setMinHeight(dp(48));
        record.setChecked(preferences.getBoolean(DiagnosticLog.ENABLED_KEY, false));
        record.setOnCheckedChangeListener((button, checked) -> {
            preferences.edit().putBoolean(DiagnosticLog.ENABLED_KEY, checked).apply();
            if (checked) DiagnosticLog.start(this, diagnosticDetails());
            else DiagnosticLog.stop();
        });
        panel.addView(record, new LinearLayout.LayoutParams(-1, -2));
        TextView recordDetails = text(13, MUTED, false);
        recordDetails.setText("Keeps what PortQuarry and iOS 6 apps print, crashes, and memory use for "
            + "the last 10 launches. Turn it on, reproduce the problem, then export the log and send it with "
            + "your report. A short crash report is always kept, even while the log is off, and Export Log "
            + "includes it.");
        panel.addView(recordDetails, new LinearLayout.LayoutParams(-1, -2));
        addAction(panel, "Export Log…", null, view -> {
            dialog.dismiss();
            chooseLogDestination();
        });
        addHeading(panel, "Community");
        addAction(panel, "Discord", null, view -> openLink("https://discord.gg/eGzEaP6TzR"));
        addAction(panel, "Telegram", null, view -> openLink("https://t.me/atomsprout"));
        addAction(panel, "Report a Problem…", null, view -> openLink("https://github.com/atomsprout/portquarry/issues/new"));
        addHeading(panel, "About");
        addAction(panel, "Source Code on GitHub", null, view -> openLink("https://github.com/atomsprout/portquarry"));
        addAction(panel, "Releases", null, view -> openLink("https://github.com/atomsprout/portquarry/releases"));
        String appVersion = appVersionName();
        if (!appVersion.isEmpty()) {
            addHeading(panel, "Version " + appVersion);
        }
        dialog.show();
        if (dialog.getWindow() != null) {
            dialog.getWindow().setBackgroundDrawable(new InsetDrawable(surface(SURFACE, 18, EDGE), dp(10)));
        }
        Button done = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        done.setAllCaps(false);
        done.setTextColor(ACCENT);
    }

    /** The stored appearance choice, defaulting to following the device. */
    private String appearancePreference() {
        String value = preferences.getString(APPEARANCE_KEY, APPEARANCE_SYSTEM);
        return APPEARANCE_LIGHT.equals(value) || APPEARANCE_DARK.equals(value) ? value : APPEARANCE_SYSTEM;
    }

    private String appearanceLabel() {
        switch (appearancePreference()) {
            case APPEARANCE_LIGHT: return "White mode";
            case APPEARANCE_DARK: return "Black mode";
            default: return "Follow system";
        }
    }

    private int themeFor(boolean dark) {
        return dark ? android.R.style.Theme_Material_NoActionBar
            : android.R.style.Theme_Material_Light_NoActionBar;
    }

    /** A context for dialogs and themed widgets, so light mode stays light after an in-place switch. */
    private Context themedContext() {
        return new ContextThemeWrapper(this, themeFor(darkAppearance));
    }

    private AlertDialog.Builder dialogBuilder() {
        return new AlertDialog.Builder(themedContext());
    }

    private boolean resolveDarkAppearance(String mode) {
        if (APPEARANCE_LIGHT.equals(mode)) return false;
        if (APPEARANCE_DARK.equals(mode)) return true;
        int night = getResources().getConfiguration().uiMode
            & android.content.res.Configuration.UI_MODE_NIGHT_MASK;
        return night == android.content.res.Configuration.UI_MODE_NIGHT_YES;
    }

    /** Sets every colour the hand-built UI draws. Views are rebuilt by buildMainLayout(). */
    private void applyPalette(boolean dark) {
        darkAppearance = dark;
        if (dark) {
            BACKGROUND = 0xff08090c;
            SURFACE = 0xff1c1f25;
            SCREEN = 0xff07080a;
            EDGE = 0xff41454e;
            TEXT = 0xffeff4fb;
            MUTED = 0xffa6b5c7;
            ACCENT = 0xffb1cbff;
            ERROR = 0xffffb7b0;
            RIPPLE = 0x3fb4c8e7;
            ICON_RIPPLE = 0x448d99ae;
            ICON = 0xffd1d5dd;
            WARNING = 0xffffa726;
        } else {
            BACKGROUND = 0xfff1f2f5;
            SURFACE = 0xffffffff;
            SCREEN = 0xfff8f8fa;
            EDGE = 0xffcdd2dc;
            TEXT = 0xff181b21;
            MUTED = 0xff5d6878;
            ACCENT = 0xff1e5fcf;
            ERROR = 0xffc0392b;
            RIPPLE = 0x332f6edb;
            ICON_RIPPLE = 0x334f5d70;
            ICON = 0xff4d5563;
            WARNING = 0xffa95400;
        }
    }

    private void chooseAppearance(AlertDialog settings) {
        final String[] modes = { APPEARANCE_SYSTEM, APPEARANCE_LIGHT, APPEARANCE_DARK };
        String current = appearancePreference();
        int checked = 0;
        for (int index = 0; index < modes.length; index++) {
            if (modes[index].equals(current)) checked = index;
        }
        dialogBuilder()
            .setTitle("Appearance")
            .setSingleChoiceItems(new String[] { "Follow system", "White mode", "Black mode" }, checked,
                (chooser, which) -> {
                    chooser.dismiss();
                    settings.dismiss();
                    setAppearance(modes[which]);
                })
            .setNegativeButton("Cancel", null)
            .show();
    }

    /**
     * Applies a new appearance to the running activity without recreating it: the
     * iOS 6 process and its open apps keep running. A new palette rebuilds the phone
     * (including the Home button) and setTheme gives later dialogs the matching style.
     */
    private void setAppearance(String mode) {
        preferences.edit().putString(APPEARANCE_KEY, mode).apply();
        boolean dark = resolveDarkAppearance(mode);
        if (dark == darkAppearance) return;
        boolean wasBooting = booting;
        booting = false;
        bootRevealing = false;
        // Stop the old BootView's animator before the layout (and that view) is replaced.
        bootView.hideBoot();
        applyPalette(dark);
        setTheme(themeFor(dark));
        buildMainLayout();
        if (running && !busy) screen.show(presentPixels);
        if (wasBooting) {
            booting = true;
            bootView.showBoot(dark);
        }
        updateControls("");
    }

    private Button addAction(LinearLayout panel, String label, QuarryIcon.Shape shape, View.OnClickListener click) {
        Button button = action(label, shape, click);
        LinearLayout.LayoutParams position = new LinearLayout.LayoutParams(-1, dp(44));
        position.topMargin = dp(6);
        panel.addView(button, position);
        return button;
    }

    private void addHeading(LinearLayout panel, String label) {
        TextView heading = text(14, MUTED, true);
        heading.setText(label);
        heading.setPadding(0, dp(14), 0, dp(2));
        panel.addView(heading);
    }

    private void copyLink(String label, Uri link) {
        getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText(label, link.toString()));
        if (Build.VERSION.SDK_INT < 33) Toast.makeText(this, "Link copied", Toast.LENGTH_SHORT).show();
    }

    private void openLink(Uri link) {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, link));
        } catch (ActivityNotFoundException error) {
            copyLink("Link", link);
        }
    }

    private void openLink(String link) {
        openLink(Uri.parse(link));
    }

    @Override
    protected void onResume() {
        super.onResume();
        DiagnosticLog.write("Foreground");
        screen.logsTouches = Log.isLoggable(TOUCH_TAG, Log.VERBOSE);
        if (firmwareDownload.active() && (!busy || waitingForDownload)) checkFirmwareDownload();
        worker.post(() -> {
            foreground = true;
            if (guestOpen) {
                NativeRuntime.nativeSetForeground(true);
                NativeRuntime.nativeSetSound(true);
                scheduleFrame(0);
            }
        });
    }

    @Override
    protected void onPause() {
        main.removeCallbacks(checkDownload);
        keepScreenOnForDownload(false);
        keepScreenOnForGuest(false);
        screen.cancelTouch();
        worker.post(() -> {
            foreground = false;
            guestWantsScreenOn = false;
            frameDeadline = 0;
            worker.removeCallbacks(tick);
            camera.stop();
            motion.stop();
            if (guestOpen) {
                NativeRuntime.nativeSetSound(false);
                NativeRuntime.nativeSetForeground(false);
            }
        });
        DiagnosticLog.write("Background");
        super.onPause();
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        DiagnosticLog.write("Memory warning, trim level " + level);
        if (level == TRIM_MEMORY_RUNNING_CRITICAL || level >= TRIM_MEMORY_MODERATE) {
            worker.post(() -> {
                if (guestOpen) NativeRuntime.nativeReleaseSuspended();
            });
        }
    }

    @Override
    protected void onDestroy() {
        destroyed = true;
        main.removeCallbacks(checkDownload);
        unregisterReceiver(battery);
        worker.post(() -> {
            closeGuest();
            guestThread.quitSafely();
        });
        super.onDestroy();
    }

    private void pickArchive() {
        pickArchive(OPEN_ARCHIVE);
    }

    private void pickArchive(int request) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        startActivityForResult(intent, request);
    }

    /** Downloads iOS 6.0 from Apple again and installs it over the current copy, as Replace Firmware does. */
    private void confirmReinstall() {
        dialogBuilder()
            .setTitle("Reinstall iOS 6.0?")
            .setMessage("PortQuarry downloads iOS 6.0 from Apple again (930 MB; use Wi-Fi) and installs it in place "
                + "of the current copy. Your iOS 6 data, settings and added apps stay. iOS 6 stops while it installs "
                + "and starts again when it is done; if the download or install fails, the current copy keeps working.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Reinstall", (ignored, which) -> downloadFirmware())
            .show();
    }

    private void downloadFirmware() {
        try {
            if (!firmwareDownload.active() && getFilesDir().getUsableSpace() < FirmwareDownload.REQUIRED_SPACE) {
                throw new IOException("Free up about 3.2 GB before downloading and installing iOS 6.");
            }
            firmwareDownload.start(this);
            checkFirmwareDownload();
        } catch (IOException | IllegalArgumentException | IllegalStateException error) {
            keepScreenOnForDownload(false);
            fail("Firmware download", false, error);
        }
    }

    private void keepScreenOnForDownload(boolean downloading) {
        screenOnForDownload = downloading;
        updateKeepScreenOn();
    }

    /** Keeps the screen on while the iOS 6 app in front has its idle timer off, as games do. */
    private void keepScreenOnForGuest(boolean wanted) {
        screenOnForGuest = wanted;
        updateKeepScreenOn();
    }

    private void updateKeepScreenOn() {
        int flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON;
        int desired = screenOnForDownload || screenOnForGuest || screenOnForTransfer ? flag : 0;
        if ((getWindow().getAttributes().flags & flag) != desired) {
            getWindow().setFlags(desired, flag);
        }
    }

    private void checkFirmwareDownload() {
        main.removeCallbacks(checkDownload);
        try {
            FirmwareDownload.Status status = firmwareDownload.status();
            keepScreenOnForDownload(status.code == DownloadManager.STATUS_RUNNING);
            if (status.packageUri != null) {
                waitingForDownload = false;
                lookUpRootKey(status.packageUri, true);
                return;
            }
            waitingForDownload = true;
            busy = true;
            String message = status.code == DownloadManager.STATUS_PAUSED
                ? "Waiting for the Apple download to continue"
                : "Downloading from Apple";
            updateControls(message + " · " + status.bytes / 1_000_000 + " of 930 MB");
            main.postDelayed(checkDownload, 750);
        } catch (IOException | SecurityException error) {
            keepScreenOnForDownload(false);
            waitingForDownload = false;
            firmwareDownload.clear();
            fail("Firmware download", false, error);
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == EXPORT_ALL && result == RESULT_OK && data != null && data.getData() != null) {
            exportAllRecords(data.getData());
            return;
        }
        if (request == IMPORT_ALL && result == RESULT_OK && data != null && data.getData() != null) {
            importAllRecords(data.getData());
            return;
        }
        if (request == IMPORT_FILE || request == EXPORT_FILE || request == IMPORT_ZIP || request == IMPORT_TREE) {
            GuestFiles owner = picker;
            picker = null;
            if (owner != null && result == RESULT_OK && data != null && data.getData() != null)
                owner.selected(request, data.getData());
            return;
        }
        if (request == EXPORT_LOG && result == RESULT_OK && data != null && data.getData() != null) {
            exportLog(data.getData());
            return;
        }
        if (request == ADD_IPA && result == RESULT_OK && data != null && data.getData() != null) {
            addApplication(data.getData());
            return;
        }
        if (request == OPEN_IPA && result == RESULT_OK && data != null && data.getData() != null) {
            openApplication(data.getData());
            return;
        }
        if (request != OPEN_ARCHIVE || result != RESULT_OK || data == null || data.getData() == null) return;
        Uri uri = data.getData();
        try (Cursor details = getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME},
                null, null, null)) {
            String name = details != null && details.moveToFirst() ? details.getString(0) : uri.getLastPathSegment();
            if (name != null && name.toLowerCase(Locale.ROOT).endsWith(".ipsw")) {
                lookUpRootKey(uri, false);
                return;
            }
        } catch (SecurityException error) {
            fail("Firmware import", false, error);
            return;
        }
        importArchive(uri, null, false);
    }

    private void lookUpRootKey(Uri uri, boolean downloaded) {
        busy = true;
        updateControls("Looking up the firmware key…");
        new Thread(() -> {
            try {
                String key = FirmwareDownload.rootKey();
                onUi(() -> importArchive(uri, key, downloaded));
            } catch (IOException error) {
                onUi(() -> requestRootKey(uri, downloaded, error.getMessage()));
            }
        }, "PortQuarry firmware key").start();
    }

    private void requestRootKey(Uri uri, boolean downloaded, String reason) {
        EditText key = new EditText(themedContext());
        key.setSingleLine(true);
        key.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        AlertDialog dialog = dialogBuilder()
            .setTitle("iOS 6 root file system key")
            .setMessage(reason + "\n\nEnter the 72-character root file system key for iPhone3,1 build 10A403.")
            .setView(key)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Install", null)
            .create();
        dialog.setOnDismissListener(ignored -> {
            busy = false;
            updateControls("");
        });
        dialog.setOnShowListener(ignored -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            String value = key.getText().toString().trim();
            if (!FirmwareDownload.isRootKey(value)) {
                key.setError("Enter all 72 hexadecimal characters.");
                return;
            }
            dialog.setOnDismissListener(null);
            dialog.dismiss();
            importArchive(uri, value, downloaded);
        }));
        dialog.show();
    }

    private void importArchive(Uri uri, String key, boolean downloaded) {
        busy = true;
        updateControls("Importing and verifying firmware…");
        worker.post(() -> {
            String generation = "firmware-" + UUID.randomUUID();
            File destination = new File(getFilesDir(), generation);
            File previous = firmwareRoot();
            try (ParcelFileDescriptor archive = getContentResolver().openFileDescriptor(uri, "r")) {
                if (archive == null) throw new IOException("Unable to open the selected firmware");
                if (key == null) {
                    NativeRuntime.nativeImport(archive.getFd(), destination.getAbsolutePath());
                } else {
                    NativeRuntime.nativeInstallIpsw(archive.getFd(), key, destination.getAbsolutePath(),
                        getCacheDir().getAbsolutePath(), (stage, fraction) -> {
                            String label = stage == 0 ? "Verifying the IPSW" : stage == 1 ? "Decrypting the disk image" : "Unpacking iOS 6";
                            onUi(() -> updateControls(label + " " + (int) (fraction * 100) + "%"));
                        });
                }
                if (!preferences.edit().putString(FIRMWARE_KEY, generation).commit()) {
                    deleteTree(destination);
                    throw new IOException("Unable to select the imported firmware");
                }
                closeGuest();
                if (downloaded || firmwareDownload.active()) firmwareDownload.clear();
                if (previous != null) deleteTree(previous);
                onUi(() -> {
                    screen.clear();
                    running = false;
                    busy = false;
                    openHome();
                });
            } catch (IOException | SecurityException error) {
                if (!generation.equals(preferences.getString(FIRMWARE_KEY, ""))) deleteTree(destination);
                if (downloaded) firmwareDownload.clear();
                fail("Firmware import", false, error);
            }
        });
    }

    private File firmwareRoot() {
        String name = preferences.getString(FIRMWARE_KEY, "");
        if (!name.matches("firmware-[0-9a-f-]{36}")) return null;
        File root = new File(getFilesDir(), name);
        return root.isDirectory() ? root : null;
    }

    private void pruneUnusedFirmware() {
        File selected = firmwareRoot();
        File[] obsolete = getFilesDir().listFiles(file -> selected != null
            && file.getName().matches("firmware-[0-9a-f-]{36}") && !file.getName().equals(selected.getName()));
        if (obsolete != null) for (File generation : obsolete) deleteTree(generation);
        long staleSince = System.currentTimeMillis() - 24 * 60 * 60 * 1000;
        pruneStaging(getFilesDir(), staleSince, "\\.firmware-[A-Za-z0-9]+|\\.portquarry-ipsw-[A-Za-z0-9]+");
        pruneStaging(getCacheDir(), staleSince,
            "portquarry-app-[A-Za-z0-9]+|portquarry-buzzbee-[0-9]+\\.ipa|BuzzBee\\.ipa"
                + "|portquarry-backup-[A-Za-z0-9]+\\.pqbackup|portquarry-import-[A-Za-z0-9]+\\.pqbackup");
    }

    private static void pruneStaging(File root, long staleSince, String names) {
        File[] abandoned = root.listFiles(file -> file.getName().matches(names) && file.lastModified() < staleSince);
        if (abandoned != null) for (File staging : abandoned) deleteTree(staging);
    }

    private static void deleteTree(File root) {
        // Never traverse archive symlinks during generation cleanup.
        try {
            android.system.StructStat info = android.system.Os.lstat(root.getAbsolutePath());
            if (android.system.OsConstants.S_ISDIR(info.st_mode)) {
                File[] children = root.listFiles();
                if (children != null) for (File child : children) deleteTree(child);
            }
            if (!root.delete()) Log.w(TAG, "Unable to remove an unused firmware entry");
        } catch (android.system.ErrnoException error) {
            if (error.errno != android.system.OsConstants.ENOENT) Log.w(TAG, "Firmware cleanup", error);
        }
    }

    private void returnHome() {
        if (busy) return;
        if (!running) {
            openHome();
            return;
        }
        worker.post(() -> {
            try {
                if (guestOpen && !NativeRuntime.nativeReturnHome()) onUi(this::openHome);
            } catch (IOException error) {
                closeGuest();
                fail("Home", true, error);
            }
        });
    }

    private void openHome() {
        File root = firmwareRoot();
        if (root == null || busy) return;
        boolean network = preferences.getBoolean(NETWORK_KEY, false);
        startGuest("iOS 6", () -> openHomeGuest(root, network));
    }

    private void openHomeGuest(File root, boolean network) throws IOException {
        File archive = File.createTempFile("portquarry-buzzbee-", ".ipa", getCacheDir());
        try {
            copyArchive(getAssets().open("BuzzBee.ipa"), archive);
            java.util.List<String> archives = new java.util.ArrayList<>();
            for (File application : importedApplications()) archives.add(application.getAbsolutePath());
            archives.add(archive.getAbsolutePath());
            NativeRuntime.nativeOpenHome(root.getAbsolutePath(), archives.toArray(new String[0]),
                getCacheDir().getAbsolutePath(), deviceDataPath(), documentsDirectory().getAbsolutePath(),
                network);
            homeRunning = true;
        } finally {
            if (!archive.delete()) Log.w(TAG, "Unable to remove the temporary BuzzBee archive");
        }
    }

    /** Imported apps live here and appear on the Home screen, as in the iOS app's Documents/Apps. */
    private File documentsDirectory() {
        return new File(getFilesDir(), "Documents");
    }

    private File applicationsDirectory() {
        return new File(documentsDirectory(), "Apps");
    }

    /** Settings and apps for the diagnostic log's header, as in the iOS app. */
    private String diagnosticDetails() {
        File root = firmwareRoot();
        StringBuilder apps = new StringBuilder();
        for (File application : importedApplications()) {
            if (apps.length() > 0) apps.append(", ");
            apps.append(application.getName());
        }
        return "Firmware: " + (root == null ? "not installed" : "iOS 6.0 (10A403) " + root.getName())
            + "\nOptions: guestNetwork=" + preferences.getBoolean(NETWORK_KEY, false)
            + ", uikitWindowServer=" + preferences.getBoolean(WINDOW_SERVER_KEY, true)
            + "\nApps: " + (apps.length() == 0 ? "none" : apps);
    }

    private void chooseLogDestination() {
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("text/plain");
        intent.putExtra(Intent.EXTRA_TITLE, "PortQuarry-log.txt");
        startActivityForResult(intent, EXPORT_LOG);
    }

    /** Shown at launch when the previous launch crashed. */
    private void offerCrashReport() {
        dialogBuilder()
            .setTitle("PortQuarry closed unexpectedly last time")
            .setMessage("A crash report was saved on this device. To help us find the cause, save the file and "
                + "send it to us on Discord or Telegram, or attach it to a GitHub issue, with a few words about "
                + "what you were doing. The gear menu has the links. Nothing is sent unless you send it. You can "
                + "also save it later with Export Log in the gear menu.")
            .setPositiveButton("Save Report…", (dialog, which) -> chooseLogDestination())
            .setNegativeButton("Not Now", null)
            .show();
    }

    private void exportLog(Uri destination) {
        worker.post(() -> {
            try (OutputStream output = getContentResolver().openOutputStream(destination, "wt")) {
                if (output == null) throw new IOException("Cannot write the selected file");
                DiagnosticLog.export(this, output);
                onUi(() -> Toast.makeText(this, "Log exported", Toast.LENGTH_SHORT).show());
            } catch (IOException | SecurityException error) {
                onUi(() -> Toast.makeText(this, "Export failed: " + error.getMessage(), Toast.LENGTH_LONG).show());
            }
        });
    }

    private String appVersionName() {
        try {
            return getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
        } catch (android.content.pm.PackageManager.NameNotFoundException error) {
            return "";
        }
    }

    /** Asks the system file picker where to put the single backup file. */
    private void chooseBackupDestination() {
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/zip");
        String stamp = new java.text.SimpleDateFormat("yyyyMMdd-HHmm", Locale.US).format(new java.util.Date());
        intent.putExtra(Intent.EXTRA_TITLE, "PortQuarry-backup-" + stamp + ".pqbackup");
        startActivityForResult(intent, EXPORT_ALL);
    }

    private void confirmImportAll() {
        dialogBuilder()
            .setTitle("Import All Records?")
            .setMessage("This replaces every iOS 6 record and all imported apps on this device with the "
                + "backup you choose. The firmware is not changed. Export your current records first if "
                + "you may need them.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Choose Backup…", (dialog, which) -> chooseBackupSource())
            .show();
    }

    private void chooseBackupSource() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        startActivityForResult(intent, IMPORT_ALL);
    }

    /** Marks the UI busy while a whole-guest transfer runs on the worker thread. */
    private void beginTransfer(String message) {
        busy = true;
        running = false;
        booting = false;
        bootRevealing = false;
        if (bootView != null) bootView.hideBoot();
        screenOnForTransfer = true;
        updateKeepScreenOn();
        screen.clear();
        updateControls(message);
        DiagnosticLog.setState(message.toLowerCase(Locale.ROOT));
    }

    private void showTransferResult(String title, String message) {
        DiagnosticLog.setState("stopped");
        AlertDialog dialog = dialogBuilder()
            .setTitle(title)
            .setMessage(message == null || message.isEmpty() ? "Unknown error" : message)
            .setPositiveButton("OK", null)
            .setCancelable(false)
            .create();
        dialog.setOnDismissListener(ignored -> openHome());
        dialog.show();
    }

    private static void copyStream(InputStream input, OutputStream output) throws IOException {
        if (input == null) throw new IOException("Cannot read the selected file");
        byte[] buffer = new byte[65536];
        for (int length; (length = input.read(buffer)) != -1; ) output.write(buffer, 0, length);
    }

    /**
     * Stops the guest, snapshots every record and imported app to a staged file, then copies it
     * to the destination chosen with the system file picker. The guest starts again afterwards.
     */
    private void exportAllRecords(Uri destination) {
        if (busy || firmwareRoot() == null) return;
        beginTransfer("Exporting all records…");
        worker.post(() -> {
            closeGuest();
            homeRunning = false;
            File staged = null;
            String message = null;
            Exception failure = null;
            try {
                staged = File.createTempFile("portquarry-backup-", ".pqbackup", getCacheDir());
                String summary = NativeRuntime.nativeExportAll(deviceDataPath(),
                    documentsDirectory().getAbsolutePath(), staged.getAbsolutePath(), appVersionName());
                try (InputStream input = new FileInputStream(staged);
                     OutputStream output = getContentResolver().openOutputStream(destination, "wt")) {
                    if (output == null) throw new IOException("Cannot write the selected file");
                    copyStream(input, output);
                }
                message = "Backup exported: " + summary;
            } catch (Exception error) {
                Log.e(TAG, "Export all records", error);
                DiagnosticLog.write("Export all records failed: " + error);
                failure = error;
                // Do not leave a partial backup under a name the user may trust later.
                try { DocumentsContract.deleteDocument(getContentResolver(), destination); } catch (Exception ignored) { }
            } finally {
                if (staged != null && staged.exists() && !staged.delete()) {
                    Log.w(TAG, "Unable to remove the temporary backup");
                }
            }
            String result = message;
            Exception problem = failure;
            onUi(() -> {
                screenOnForTransfer = false;
                updateKeepScreenOn();
                busy = false;
                updateControls("");
                showTransferResult(problem == null ? "Backup exported" : "Export failed",
                    problem == null ? result : problem.getMessage());
            });
        });
    }

    /**
     * Opens the selected backup, checks it completely and only then replaces the guest records
     * and imported apps. The worker thread stops the guest first; the UI starts it again after.
     */
    private void importAllRecords(Uri source) {
        if (busy || firmwareRoot() == null) return;
        beginTransfer("Importing all records…");
        worker.post(() -> {
            closeGuest();
            homeRunning = false;
            File staged = null;
            String message = null;
            Exception failure = null;
            try {
                staged = File.createTempFile("portquarry-import-", ".pqbackup", getCacheDir());
                try (InputStream input = getContentResolver().openInputStream(source);
                     FileOutputStream output = new FileOutputStream(staged)) {
                    copyStream(input, output);
                }
                String summary = NativeRuntime.nativeImportAll(deviceDataPath(),
                    documentsDirectory().getAbsolutePath(), staged.getAbsolutePath());
                message = "Backup imported: " + summary;
            } catch (Exception error) {
                Log.e(TAG, "Import all records", error);
                DiagnosticLog.write("Import all records failed: " + error);
                failure = error;
            } finally {
                if (staged != null && staged.exists() && !staged.delete()) {
                    Log.w(TAG, "Unable to remove the temporary import");
                }
            }
            String result = message;
            Exception problem = failure;
            onUi(() -> {
                screenOnForTransfer = false;
                updateKeepScreenOn();
                busy = false;
                updateControls("");
                showTransferResult(problem == null ? "Backup imported" : "Import failed",
                    problem == null ? result : problem.getMessage());
            });
        });
    }

    private java.util.List<File> importedApplications() {
        File[] found = applicationsDirectory().listFiles(file ->
            file.isFile() && file.getName().toLowerCase(Locale.ROOT).endsWith(".ipa"));
        java.util.List<File> applications = new java.util.ArrayList<>();
        if (found != null) applications.addAll(java.util.Arrays.asList(found));
        java.util.Collections.sort(applications);
        return applications;
    }

    /** Copies a picked IPA into the app's folder and shows it on the running Home screen at once. */
    private void addApplication(Uri uri) {
        String name = null;
        try (Cursor details = getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME},
                null, null, null)) {
            if (details != null && details.moveToFirst()) name = details.getString(0);
        } catch (SecurityException ignored) {
            // The name only labels the copy.
        }
        if (name == null || name.contains("/") || name.startsWith(".")
                || !name.toLowerCase(Locale.ROOT).endsWith(".ipa")) {
            name = "App-" + System.currentTimeMillis() + ".ipa";
        }
        File target = new File(applicationsDirectory(), name);
        worker.post(() -> {
            try {
                File directory = applicationsDirectory();
                if (!directory.isDirectory() && !directory.mkdirs()) {
                    throw new IOException("Cannot create the folder for imported apps");
                }
                File staging = new File(directory, ".adding-" + System.nanoTime());
                try {
                    copyArchive(getContentResolver().openInputStream(uri), staging);
                    NativeRuntime.nativeValidateIpa(staging.getAbsolutePath());
                    if (!staging.renameTo(target)) throw new IOException("Cannot save the imported app");
                } finally {
                    if (staging.exists() && !staging.delete()) Log.w(TAG, "Unable to remove a partial import");
                }
            } catch (IOException | SecurityException error) {
                fail("Add App", false, error instanceof IOException ? (IOException) error : new IOException(error));
                return;
            }
            if (guestOpen && homeRunning) {
                try {
                    NativeRuntime.nativeInstallApplication(target.getAbsolutePath(),
                        getCacheDir().getAbsolutePath(), documentsDirectory().getAbsolutePath());
                    return;
                } catch (IOException error) {
                    // An app with the same identifier is already there, for example: start Home again.
                    Log.w(TAG, "Live install failed; restarting the Home screen", error);
                }
            }
            onUi(() -> {
                if (guestOpen && !homeRunning) {
                    Toast.makeText(this, "Added to the Home screen", Toast.LENGTH_SHORT).show();
                } else {
                    openHome();
                }
            });
        });
    }

    private static final int EXPORT_DATA = 0;
    private static final int IMPORT_DATA = 1;
    private static final int CLEAR_DATA = 2;

    private String appDataStorage() {
        File directory = getExternalFilesDir(null);
        return directory == null ? "" : directory.getAbsolutePath();
    }

    private static final int IMPORT_FILE = 5, EXPORT_FILE = 6, IMPORT_ZIP = 7, IMPORT_TREE = 8;
    private GuestFiles picker;

    private final class GuestFiles {
        private final String id;
        private final boolean snapshots;
        private final LinearLayout panel = new LinearLayout(MainActivity.this);
        private final AlertDialog dialog;
        private String path = "", source, operation, exportPath;

        private final String version;

        GuestFiles(String identifier, boolean backups) { this(identifier, backups, null); }

        GuestFiles(String identifier, boolean backups, String appVersion) {
            version = appVersion;
            id = identifier;
            snapshots = backups;
            panel.setOrientation(LinearLayout.VERTICAL);
            panel.setPadding(dp(20), dp(8), dp(20), dp(6));
            ScrollView scroll = new ScrollView(MainActivity.this);
            scroll.addView(panel);
            dialog = dialogBuilder()
                .setTitle(id.equals("/firmware") ? "Firmware" : id.equals("/data") ? "Guest Data" : version != null ? "Compatibility" : backups ? "Backups" : "App Files").setView(scroll)
                .setPositiveButton("Done", null).show();
            read();
        }

        private void read() { run(version != null ? "settings" : snapshots ? "backups" : "list", path, "", null); }

        private String child(String name) { return path.isEmpty() ? name : path + "/" + name; }

        private void prompt(String title, String initial, String action) {
            EditText input = new EditText(themedContext());
            input.setSingleLine(true);
            input.setText(initial);
            input.selectAll();
            dialogBuilder().setTitle(title).setView(input)
                .setNegativeButton("Cancel", null).setPositiveButton("Save", (d, w) -> {
                    String name = input.getText().toString().trim();
                    if (name.isEmpty() || name.contains("/") || name.equals(".") || name.equals("..")) {
                        Toast.makeText(MainActivity.this, "Invalid name", Toast.LENGTH_LONG).show();
                        return;
                    }
                    run(action, child(name), source == null ? "" : source, null);
                }).show();
        }

        private void confirm(String title, Runnable task) {
            dialogBuilder().setTitle(title)
                .setMessage("Changes restart iOS 6.").setNegativeButton("Cancel", null)
                .setPositiveButton("Continue", (d, w) -> task.run()).show();
        }

        // A document provider can return arbitrary names or deep hierarchies.
        // Stage the entire selection privately before handing it to the guest.
        private void stageTree(Uri tree, String parentId, File destination, int depth, int[] remaining)
                throws IOException {
            if (depth > 64 || !destination.mkdir()) throw new IOException("Cannot stage folder");
            Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentId);
            String[] columns = {DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_MIME_TYPE};
            try (Cursor entries = getContentResolver().query(children, columns, null, null, null)) {
                if (entries == null) throw new IOException("Cannot read folder");
                while (entries.moveToNext()) {
                    String childId = entries.getString(0);
                    String name = entries.getString(1);
                    if (--remaining[0] < 0 || !validName(name) || childId == null)
                        throw new IOException("Invalid or oversized folder");
                    File child = new File(destination, name);
                    if (DocumentsContract.Document.MIME_TYPE_DIR.equals(entries.getString(2))) {
                        stageTree(tree, childId, child, depth+1, remaining);
                    } else {
                        if (!child.createNewFile()) throw new IOException("Duplicate filename");
                        Uri doc = DocumentsContract.buildDocumentUriUsingTree(tree, childId);
                        copyArchive(getContentResolver().openInputStream(doc), child);
                    }
                }
                Bundle extras = entries.getExtras();
                if (extras != null && (extras.getBoolean(DocumentsContract.EXTRA_LOADING)
                        || extras.containsKey(DocumentsContract.EXTRA_ERROR)))
                    throw new IOException("The provider has not finished loading the folder");
            }
        }

        private boolean validName(String name) {
            return name != null && !name.isEmpty() && !name.equals(".") && !name.equals("..")
                && !name.contains("/") && !name.contains("\\") && name.indexOf(0) < 0;
        }

        private void discardStage(File file) {
            File[] children = file.listFiles();
            if (children != null) for (File child : children) discardStage(child);
            file.delete();
        }

        private void pick(int code, String name) {
            Intent intent = new Intent(code == EXPORT_FILE ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType(code == IMPORT_ZIP ? "application/zip" : "*/*");
            if (code == EXPORT_FILE) {
                intent.putExtra(Intent.EXTRA_TITLE, name);
                exportPath = child(name);
            }
            if (code == IMPORT_TREE) intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
            picker = this;
            try { startActivityForResult(intent, code); }
            catch (ActivityNotFoundException error) {
                picker = null;
                Toast.makeText(MainActivity.this, "No document picker available", Toast.LENGTH_LONG).show();
            }
        }

        void selected(int request, Uri uri) {
            if (!dialog.isShowing()) return;
            if (request == EXPORT_FILE) { run("export", exportPath, "", uri); return; }
            String name = null;
            try {
                Uri selected = request == IMPORT_TREE
                    ? DocumentsContract.buildDocumentUriUsingTree(uri, DocumentsContract.getTreeDocumentId(uri)) : uri;
                try (Cursor cursor = getContentResolver().query(selected, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
                    if (cursor != null && cursor.moveToFirst()) name = cursor.getString(0);
                }
            } catch (RuntimeException error) {
                Toast.makeText(MainActivity.this, "Cannot read selected document", Toast.LENGTH_LONG).show();
                return;
            }
            if (!validName(name)) {
                Toast.makeText(MainActivity.this, "Invalid document name", Toast.LENGTH_LONG).show();
                return;
            }
            String target = request == IMPORT_ZIP ? path : child(name);
            confirm("Import " + name + " into " + path + "?",
                () -> run(request == IMPORT_ZIP ? "unzip" : "import", target, request == IMPORT_TREE ? "folder" : "", uri));
        }

        private void choices(String title, String[] labels, String[] values, int index, String[] settings) {
            int current = java.util.Arrays.asList(values).indexOf(settings[index]);
            String label = current >= 0 ? labels[current] : settings[index];
            addAction(panel, title + " · " + label, null, v -> dialogBuilder()
                .setTitle(title).setSingleChoiceItems(labels, current, (d, selected) -> {
                    d.dismiss();
                    settings[index] = values[selected];
                    showOptions(settings, null);
                }).setNegativeButton("Cancel", null).show());
        }

        private void showOptions(String[] settings, String error) {
            panel.removeAllViews();
            if (error != null) addAppDetail(panel, error);
            if (settings.length != 4) return;
            String[] languages = {"","en","zh-Hans","zh-Hant","ja","ko","fr","de","es","it","pt","ru","nl","pl","tr","sv","ar"};
            String[] names = {"System","English","简体中文","繁體中文","日本語","한국어","Français","Deutsch","Español",
                "Italiano","Português","Русский","Nederlands","Polski","Türkçe","Svenska","العربية"};
            choices("Language", names, languages, 0, settings);
            String[] codes = Locale.getISOCountries();
            String[] regions = new String[codes.length+1];
            String[] labels = new String[regions.length];
            regions[0] = "";
            labels[0] = "System";
            for (int i = 0; i < codes.length; i++) {
                regions[i+1] = codes[i];
                labels[i+1] = new Locale("", codes[i]).getDisplayCountry();
            }
            choices("Region", labels, regions, 1, settings);
            choices("Frame-paced Touch", new String[]{"Automatic","On","Off"}, new String[]{"","on","off"}, 2, settings);
            if (id.equals("com.rovio.angrybirdsrio") && version.equals("2.4.0"))
                choices("Rio 2.4.0 HD Textures", new String[]{"On","Off"}, new String[]{"","off"}, 3, settings);
            addAppDetail(panel, "System follows iOS 6 settings. Automatic touch pacing is on for Minecraft PE. Saving restarts iOS 6.");
            addAction(panel, "Save", null, v -> run("configure", "", android.text.TextUtils.join("|", settings), null));
            addAction(panel, "Reset to Defaults", null, v -> run("configure", "", "|||", null));
        }

        private void showRows(String[] rows, String message) {
            if (!dialog.isShowing()) return;
            panel.removeAllViews();
            if (version != null) { showOptions(rows, message); return; }
            if (message != null) addAppDetail(panel, message);
            boolean writable = !id.equals("/firmware") && (!id.equals("/data") ||
                path.equals("mobile/Media") || path.startsWith("mobile/Media/") || path.equals("tmp") || path.startsWith("tmp/"));
            if (id.equals("/data") && !writable) addAppDetail(panel, "Edit files in mobile/Media or tmp.");
            if (snapshots) {
                addAction(panel, "Create Backup", null, v -> prompt("Backup name", "", "backup"));
            } else if (!path.isEmpty()) {
                addAppDetail(panel, path);
                addAction(panel, "Up One Folder", null, v -> {
                    path = path.substring(0, Math.max(0, path.lastIndexOf('/')));
                    read();
                });
                if (writable) {
                    addAction(panel, "New Folder", null, v -> prompt("Folder name", "", "mkdir"));
                    addAction(panel, "Import File", null, v -> pick(IMPORT_FILE, null));
                    addAction(panel, "Import Folder", null, v -> pick(IMPORT_TREE, null));
                    addAction(panel, "Extract ZIP Here", null, v -> pick(IMPORT_ZIP, null));
                    if (source != null) {
                        addAction(panel, "Paste " + new File(source).getName(), null,
                            v -> prompt("Paste as", new File(source).getName(), operation));
                        addAction(panel, "Cancel Paste", null, v -> { source = null; read(); });
                    }
                }
            }
            if (rows.length == 0 && message == null) addAppDetail(panel, snapshots ? "No backups" : "Empty folder");
            for (int i = 0; i < rows.length; i += 4) {
                boolean folder = rows[i].equals("d");
                String name = rows[i+1];
                String key = child(name);
                String size = android.text.format.Formatter.formatFileSize(MainActivity.this, Long.parseLong(rows[i+2]));
                if (snapshots) {
                    addAction(panel, name + " · " + size, null, v -> confirm("Replace current data with " + name + "?",
                        () -> run("restore", name, "", null)));
                    addAppDetail(panel, java.text.DateFormat.getDateTimeInstance().format(new java.util.Date(Long.parseLong(rows[i+3])*1000L)));
                } else {
                    addAction(panel, folder ? name + "/" : name + " · " + size, null, v -> {
                        if ((path.isEmpty() || !writable) && folder) { path = key; read(); return; }
                        if (!writable) return;
                        String[] options = {folder ? "Open" : "Export", "Copy", "Move", "Delete"};
                        dialogBuilder().setTitle(name).setItems(options, (d, index) -> {
                            if (index == 0) {
                                if (folder) { path = key; read(); } else pick(EXPORT_FILE, name);
                            } else if (index == 3) {
                                confirm("Delete " + name + " and its contents?", () -> run("delete", key, "", null));
                            } else {
                                source = key;
                                operation = index == 1 ? "copy" : "move";
                                read();
                            }
                        }).show();
                    });
                }
            }
        }

        private void run(String op, String item, String other, Uri uri) {
            if (busy) { addAppDetail(panel, "iOS 6 is busy"); return; }
            String current = path;
            boolean writing = !op.equals("settings") && !op.equals("list") && !op.equals("backups") && !op.equals("export");
            panel.removeAllViews();
            addAppDetail(panel, "Working…");
            Runnable task = () -> {
                String error = null;
                File temp = null;
                try {
                    if (uri != null) {
                        temp = new File(getCacheDir(), UUID.randomUUID().toString());
                        if (other.equals("folder")) stageTree(uri, DocumentsContract.getTreeDocumentId(uri), temp, 0, new int[]{50000});
                        else if (!op.equals("export")) copyArchive(getContentResolver().openInputStream(uri), temp);
                    }
                    if (writing || uri != null) NativeRuntime.nativeAppFiles(op, deviceDataPath(), appDataStorage(), id,
                        item, temp == null ? other : temp.getAbsolutePath());
                    if (op.equals("export")) {
                        try (InputStream in = new java.io.FileInputStream(temp);
                             OutputStream out = getContentResolver().openOutputStream(uri)) {
                            if (out == null) throw new IOException("Cannot write document");
                            byte[] buffer = new byte[65536];
                            for (int n; (n = in.read(buffer)) != -1;) out.write(buffer, 0, n);
                        }
                    }
                } catch (IOException | RuntimeException problem) { error = problem.toString(); }
                finally { if (temp != null) discardStage(temp); }
                String failure = error;
                try {
                    String[] rows = NativeRuntime.nativeAppFiles(version != null ? "settings" : snapshots ? "backups" : "list",
                        deviceDataPath(), id.equals("/firmware") ? firmwareRoot().getAbsolutePath() : appDataStorage(), id, current, "");
                    onUi(() -> {
                        if (failure == null && writing) source = null;
                        showRows(rows, failure);
                    });
                } catch (IOException problem) { onUi(() -> showRows(new String[0], problem.getMessage())); }
            };
            File root = firmwareRoot();
            if (writing && running && root != null) {
                boolean network = preferences.getBoolean(NETWORK_KEY, false);
                startGuest("iOS 6", () -> { task.run(); openHomeGuest(root, network); });
            } else worker.post(() -> { if (writing) closeGuest(); task.run(); });
        }
    }

    private void showAppDetails(AlertDialog settings, File application, String name) {
        LinearLayout panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setPadding(dp(22), dp(8), dp(22), dp(6));
        ScrollView scroll = new ScrollView(this);
        scroll.addView(panel);
        AlertDialog dialog = dialogBuilder().setTitle(name).setView(scroll)
            .setPositiveButton("Back", null).show();
        refreshAppDetails(settings, dialog, panel, application, null);
    }

    private void refreshAppDetails(AlertDialog settings, AlertDialog dialog, LinearLayout panel,
                                   File application, String message) {
        panel.removeAllViews();
        addAppDetail(panel, "Loading app details…");
        worker.post(() -> {
            String[] fields = null;
            String failure = null;
            File archive = application;
            try {
                if (archive == null) {
                    archive = File.createTempFile("portquarry-buzzbee-", ".ipa", getCacheDir());
                    copyArchive(getAssets().open("BuzzBee.ipa"), archive);
                }
                fields = NativeRuntime.nativeAppDetails(archive.getAbsolutePath(), deviceDataPath(), appDataStorage());
            } catch (IOException error) {
                failure = error.getMessage();
            } finally {
                if (application == null && archive != null && !archive.delete()) {
                    Log.w(TAG, "Unable to remove the temporary BuzzBee archive");
                }
            }
            String[] details = fields;
            String errorMessage = failure;
            onUi(() -> {
                if (!dialog.isShowing()) return;
                panel.removeAllViews();
                if (details != null) {
                    dialog.setTitle(details[0]);
                    addAppDetail(panel, "Name: " + details[0]);
                    addAppDetail(panel, "Bundle Identifier: " + details[1]);
                    addAppDetail(panel, "Version: " + (details[2].isEmpty() ? "Unknown" : details[2]));
                    addAppDetail(panel, "Minimum iOS: " + (details[3].isEmpty() ? "Unknown" : details[3]));
                    String size = details[4].isEmpty() ? "No data yet" :
                        android.text.format.Formatter.formatFileSize(this, Long.parseLong(details[4]));
                    addAppDetail(panel, "App Data: " + size);
                } else if (errorMessage != null) {
                    addAppDetail(panel, errorMessage);
                }
                addAction(panel, "Open", null, view -> {
                    if (busy) return;
                    dialog.dismiss();
                    settings.dismiss();
                    if (application != null) openApplication(Uri.fromFile(application));
                    else openBundledApplication();
                }).setEnabled(firmwareRoot() != null);
                if (details != null) {
                    boolean hasData = !details[4].isEmpty();
                    boolean canImport = hasData && Boolean.parseBoolean(details[5]);
                    addAction(panel, "Compatibility", null, v -> new GuestFiles(details[1], false, details[2])).setEnabled(hasData);
                    addAction(panel, "App Files", null, v -> new GuestFiles(details[1], false)).setEnabled(hasData);
                    addAction(panel, "Backups", null, v -> new GuestFiles(details[1], true)).setEnabled(hasData);
                    addAction(panel, "Export Data", null, view ->
                        changeAppData(settings, dialog, panel, application, details[1], EXPORT_DATA))
                        .setEnabled(hasData);
                    addAction(panel, "Import Data", null, view ->
                        confirmAppDataChange(settings, dialog, panel, application, details[1], IMPORT_DATA))
                        .setEnabled(canImport);
                    addAction(panel, "Clear Data", null, view ->
                        confirmAppDataChange(settings, dialog, panel, application, details[1], CLEAR_DATA))
                        .setEnabled(hasData);
                    if (hasData && !canImport) {
                        addAppDetail(panel, "To import, place the backup in App Data/" + details[1]
                            + " inside PortQuarry’s external files folder.");
                    }
                }
                if (application != null) {
                    addAction(panel, "Remove", null, view -> confirmRemoval(application, () -> {
                        dialog.dismiss();
                        settings.dismiss();
                        showSettings();
                    }));
                }
                if (message != null) addAppDetail(panel, message);
            });
        });
    }

    private void addAppDetail(LinearLayout panel, String value) {
        TextView line = text(14, TEXT, false);
        line.setText(value);
        line.setTextIsSelectable(true);
        line.setPadding(0, dp(4), 0, dp(4));
        panel.addView(line);
    }

    private void confirmAppDataChange(AlertDialog settings, AlertDialog dialog, LinearLayout panel,
                                      File application, String identifier, int action) {
        boolean importing = action == IMPORT_DATA;
        String title = importing ? "Import Data" : "Clear Data";
        dialogBuilder()
            .setTitle(title)
            .setMessage(importing ? "This replaces the app’s current data for each folder included in the backup."
                : "This deletes the app’s Documents and Library data. The app stays installed.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton(title, (confirmation, which) ->
                changeAppData(settings, dialog, panel, application, identifier, action))
            .show();
    }

    private void changeAppData(AlertDialog settings, AlertDialog dialog, LinearLayout panel,
                               File application, String identifier, int action) {
        if (busy) return;
        panel.removeAllViews();
        addAppDetail(panel, "Working…");
        Runnable change = () -> {
            String message;
            try {
                String path = NativeRuntime.nativeAppDataChange(action, deviceDataPath(), appDataStorage(), identifier);
                if (action == EXPORT_DATA) message = "Exported to " + path;
                else message = action == IMPORT_DATA ? "App data imported." : "App data cleared.";
            } catch (IOException error) {
                message = error.getMessage();
            }
            String result = message;
            onUi(() -> {
                if (dialog.isShowing()) refreshAppDetails(settings, dialog, panel, application, result);
            });
        };
        File root = firmwareRoot();
        if (action != EXPORT_DATA && root != null && running) {
            boolean network = preferences.getBoolean(NETWORK_KEY, false);
            // startGuest closes the guest and suspended apps on the worker before changing data.
            startGuest("iOS 6", () -> {
                change.run();
                openHomeGuest(root, network);
            });
        } else {
            worker.post(() -> {
                if (action != EXPORT_DATA) closeGuest();
                change.run();
            });
        }
    }

    private void openBundledApplication() {
        File root = firmwareRoot();
        if (root == null || busy) return;
        boolean network = preferences.getBoolean(NETWORK_KEY, false);
        startGuest("BuzzBee", () -> {
            File archive = File.createTempFile("portquarry-buzzbee-", ".ipa", getCacheDir());
            try {
                copyArchive(getAssets().open("BuzzBee.ipa"), archive);
                try (ParcelFileDescriptor source = ParcelFileDescriptor.open(archive, ParcelFileDescriptor.MODE_READ_ONLY)) {
                    if (!openApplication(root, source, network)) throw new IOException("Unable to open BuzzBee");
                }
            } finally {
                if (!archive.delete()) Log.w(TAG, "Unable to remove the temporary BuzzBee archive");
            }
        });
    }

    /** SpringBoard's delete button asks first, as iOS does, then removes the imported app. */
    private void confirmRemoval(File application) {
        confirmRemoval(application, () -> {});
    }

    private void confirmRemoval(File application, Runnable removed) {
        File parent = application.getParentFile();
        try {
            if (parent == null || !parent.getCanonicalFile().equals(applicationsDirectory().getCanonicalFile())) return;
        } catch (IOException error) {
            return;
        }
        String title = application.getName().replaceFirst("(?i)\\.ipa$", "");
        dialogBuilder()
            .setTitle("Remove “" + title + "”?")
            .setMessage("The app is deleted from PortQuarry.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Remove", (dialog, which) -> worker.post(() -> {
                if (!application.delete() && application.exists()) {
                    fail("Remove App", false, new IOException("Cannot delete " + application.getName()));
                    return;
                }
                onUi(removed);
                if (!guestOpen || !homeRunning) return;
                try {
                    if (NativeRuntime.nativeUninstallApplication(application.getAbsolutePath())) return;
                } catch (IOException error) {
                    Log.w(TAG, "Live removal failed; restarting the Home screen", error);
                }
                onUi(this::openHome);
            }))
            .show();
    }

    private void openApplication(Uri uri) {
        File root = firmwareRoot();
        if (root == null || busy) return;
        boolean network = preferences.getBoolean(NETWORK_KEY, false);
        startGuest("IPA", () -> {
            try {
                // Local document providers can give Rust direct, seekable access to the ZIP.
                try (ParcelFileDescriptor source = getContentResolver().openFileDescriptor(uri, "r")) {
                    if (source != null && openApplication(root, source, network)) return;
                } catch (FileNotFoundException ignored) {
                    // Some providers expose only an InputStream, or return a pipe.
                }
                File archive = File.createTempFile("portquarry-import-", ".ipa", getCacheDir());
                try {
                    copyArchive(getContentResolver().openInputStream(uri), archive);
                    try (ParcelFileDescriptor source = ParcelFileDescriptor.open(
                            archive, ParcelFileDescriptor.MODE_READ_ONLY)) {
                        if (!openApplication(root, source, network)) {
                            throw new IOException("Unable to seek in the copied IPA");
                        }
                    }
                } finally {
                    if (!archive.delete()) Log.w(TAG, "Unable to remove the temporary IPA");
                }
            } catch (SecurityException error) {
                throw new IOException("Cannot read the selected file", error);
            }
        });
    }

    private boolean openApplication(File root, ParcelFileDescriptor source, boolean network) throws IOException {
        return NativeRuntime.nativeOpenApplication(root.getAbsolutePath(), source.getFd(),
            getCacheDir().getAbsolutePath(), deviceDataPath(), network);
    }

    private void openSafari() {
        EditText address = new EditText(themedContext());
        address.setSingleLine(true);
        address.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        address.setText(preferences.getString(SAFARI_ADDRESS, "http://info.cern.ch/"));
        AlertDialog dialog = dialogBuilder().setTitle("Open Safari")
            .setMessage("Open an address in iOS 6 Safari using your device’s internet connection.")
            .setView(address).setNegativeButton("Cancel", null).setPositiveButton("Open", null).create();
        dialog.setOnShowListener(ignored -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            String url = address.getText().toString().trim();
            Uri parsed = Uri.parse(url);
            if (!("http".equals(parsed.getScheme()) || "https".equals(parsed.getScheme()))
                    || parsed.getHost() == null || url.length() > 4096 || !url.matches("[!-~]+")) {
                address.setError("Enter a full http:// or https:// address.");
                return;
            }
            preferences.edit().putString(SAFARI_ADDRESS, url).apply();
            dialog.dismiss();
            openSystemApp("Safari", "com.apple.mobilesafari", url);
        }));
        dialog.show();
    }

    private void openSystemApp(String title, String identifier, String url) {
        File root = firmwareRoot();
        if (root == null || busy) return;
        boolean network = url != null || preferences.getBoolean(NETWORK_KEY, false);
        worker.post(() -> {
            try {
                if (guestOpen && NativeRuntime.nativeOpenShortcut(identifier, network, url)) return;
                onUi(() -> {
                    if (!busy) startGuest(title, () -> NativeRuntime.nativeOpenSystemApp(root.getAbsolutePath(),
                        deviceDataPath(), identifier, network, url));
                });
            } catch (IOException error) {
                fail(title, false, error);
            }
        });
    }

    private String deviceDataPath() {
        return new File(getFilesDir(), "ios6-data").getAbsolutePath();
    }

    private interface GuestStart {
        void open() throws IOException;
    }

    private void startGuest(String title, GuestStart start) {
        busy = true;
        running = false;
        booting = true;
        bootRevealing = false;
        screen.clear();
        bootView.showBoot(darkAppearance);
        updateControls("Starting " + title + "…");
        DiagnosticLog.setState("starting " + title);
        worker.post(() -> {
            closeGuest();
            homeRunning = false;
            try {
                start.open();
                if (!foreground) NativeRuntime.nativeSetSound(false);
                long deadline = SystemClock.uptimeMillis() + 45_000;
                // Game loaders may need several execution slices before they present.
                // A single render call also has a guest instruction budget.
                while (true) {
                    long remaining = deadline - SystemClock.uptimeMillis();
                    if (remaining <= 0) {
                        throw new IOException("Timed out waiting for the first iOS frame");
                    }
                    if (NativeRuntime.nativeRender((int) Math.min(remaining, 100), renderPixels)) {
                        break;
                    }
                }
                guestOpen = true;
                DiagnosticLog.setState("running " + title);
                publishFrame(true);
                scheduleFrame(0);
            } catch (IOException error) {
                closeGuest();
                fail(title, true, error);
            }
        });
    }

    private void copyArchive(InputStream source, File archive) throws IOException {
        if (source == null) throw new IOException("Cannot read the selected file");
        try (InputStream input = source; FileOutputStream output = new FileOutputStream(archive)) {
            byte[] buffer = new byte[8192];
            for (int length; (length = input.read(buffer)) != -1; ) output.write(buffer, 0, length);
        }
    }

    private void renderNext() {
        if (!foreground || !guestOpen) return;
        try {
            boolean rendered = NativeRuntime.nativeRender(20, renderPixels);
            camera.update(NativeRuntime.nativeWantsCamera());
            motion.update(NativeRuntime.nativeAccelerometerInterval(), NativeRuntime.nativeGyroInterval(),
                NativeRuntime.nativeMagnetometerInterval());
            boolean wantsScreenOn = NativeRuntime.nativeGuestWantsScreenOn();
            if (wantsScreenOn != guestWantsScreenOn) {
                guestWantsScreenOn = wantsScreenOn;
                onUi(() -> keepScreenOnForGuest(wantsScreenOn));
            }
            String removal = NativeRuntime.nativeTakeApplicationRemoval();
            if (removal != null) onUi(() -> confirmRemoval(new File(removal)));
            noticeBlockedNetwork();
            if (rendered) {
                DiagnosticLog.frame();
                publishFrame(false);
                // A frame can span several native render calls. Allow short frames
                // to use spare time accumulated while earlier frames were slow.
                long now = SystemClock.elapsedRealtimeNanos();
                frameDeadline = Math.max(frameDeadline + FRAME_INTERVAL_NS, now - 3 * FRAME_INTERVAL_NS);
                scheduleFrame(Math.max(0, (frameDeadline - now + 999_999) / 1_000_000));
            } else {
                scheduleFrame(0);
            }
        } catch (IOException error) {
            closeGuest();
            fail("iOS 6", true, error);
        }
    }

    /** Worker thread. Tells the user once per launch that iOS 6 wanted the network it may not use. */
    private void noticeBlockedNetwork() {
        long blocked = NativeRuntime.nativeBlockedNetworkAttempts();
        if (blocked == blockedNetworkAttempts) return;
        blockedNetworkAttempts = blocked;
        if (toldAboutNetwork) return;
        toldAboutNetwork = true;
        DiagnosticLog.write("iOS 6 tried to use the network while Guest network access was off");
        onUi(() -> Toast.makeText(this,
            "iOS 6 tried to use the network. Turn on Guest network access in Settings to allow it.",
            Toast.LENGTH_LONG).show());
    }

    private void publishFrame(boolean first) {
        synchronized (frameLock) {
            int[] previous = presentPixels;
            presentPixels = renderPixels;
            renderPixels = previous;
            firstFramePending |= first;
            if (framePending) return;
            framePending = true;
        }
        onUi(() -> {
            boolean startsGuest;
            synchronized (frameLock) {
                framePending = false;
                startsGuest = firstFramePending;
                firstFramePending = false;
                if (startsGuest || (running && !busy)) screen.show(presentPixels);
            }
            if (startsGuest) {
                busy = false;
                running = true;
                updateControls("");
                if (booting) {
                    booting = false;
                    bootRevealing = true;
                    bootView.startReveal(() -> bootRevealing = false);
                }
            }
        });
    }

    private void scheduleFrame(long delay) {
        worker.removeCallbacks(tick);
        if (foreground && guestOpen) worker.postDelayed(tick, delay);
    }

    private void closeGuest() {
        worker.removeCallbacks(tick);
        frameDeadline = 0;
        camera.stop();
        motion.stop();
        NativeRuntime.nativeClose();
        guestOpen = false;
        guestWantsScreenOn = false;
        onUi(() -> keepScreenOnForGuest(false));
    }

    private void fail(String operation, boolean guest, Exception error) {
        Log.e(TAG, operation, error);
        DiagnosticLog.write(operation + " failed: " + error);
        if (guest) DiagnosticLog.setState("stopped");
        onUi(() -> {
            busy = false;
            booting = false;
            bootRevealing = false;
            bootView.hideBoot();
            String message = operation + " failed. " + error.getMessage();
            if (guest) {
                running = false;
                screen.clear();
            } else if (running) {
                dialogBuilder().setTitle(operation).setMessage(error.getMessage())
                    .setPositiveButton("OK", null).show();
            }
            updateControls(message, true);
        });
    }

    private void onUi(Runnable action) {
        runOnUiThread(() -> { if (!destroyed) action.run(); });
    }

    private void updateControls(String message) {
        updateControls(message, false);
    }

    private void updateControls(String message, boolean failed) {
        boolean ready = firmwareRoot() != null;
        settingsButton.setEnabled(!busy);
        settingsButton.setAlpha(busy ? 0.45f : 1f);
        homeButton.setEnabled(!busy && ready);
        homeButton.setAlpha(!busy && ready ? 1f : 0.55f);
        placeholder.setVisibility((!running || busy) && !booting && !bootRevealing ? View.VISIBLE : View.GONE);
        placeholderTitle.setText(ready ? "iOS 6" : "Set up iOS 6");
        placeholderDetails.setTextColor(failed ? ERROR : MUTED);
        placeholderDetails.setText(busy || failed ? message
            : ready ? "iPhone 4" : "Download iOS 6 from Apple or choose a firmware file already on this device.");
        placeholderAction.setVisibility(!busy && ready ? View.VISIBLE : View.GONE);
        firmwareChoices.setVisibility(!busy && !ready ? View.VISIBLE : View.GONE);
        progress.setVisibility(busy && !booting && !bootRevealing ? View.VISIBLE : View.GONE);
        cancelDownload.setVisibility(waitingForDownload ? View.VISIBLE : View.GONE);
    }

    private int dp(int value) {
        return Math.round(getResources().getDisplayMetrics().density * value);
    }

    private final class PhoneLayout extends LinearLayout {
        PhoneLayout() {
            super(MainActivity.this);
        }

        @Override
        protected void onMeasure(int widthSpec, int heightSpec) {
            int horizontal = getPaddingLeft() + getPaddingRight();
            int vertical = getPaddingTop() + getPaddingBottom() + dp(TOP_BEZEL) + dp(BOTTOM_BEZEL);
            int width = Math.min(MeasureSpec.getSize(widthSpec), dp(460)) - horizontal;
            int height = MeasureSpec.getSize(heightSpec) - vertical;
            int displayWidth = Math.max(0, Math.min(width, height * GUEST_WIDTH / GUEST_HEIGHT));
            int displayHeight = displayWidth * GUEST_HEIGHT / GUEST_WIDTH;
            super.onMeasure(MeasureSpec.makeMeasureSpec(horizontal + displayWidth, MeasureSpec.EXACTLY),
                MeasureSpec.makeMeasureSpec(vertical + displayHeight, MeasureSpec.EXACTLY));
        }
    }

    private final class ScreenView extends View {
        private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
        private final RectF bounds = new RectF();
        private Bitmap frame;
        // The fingers on the guest screen, by pointer id. Games such as Minecraft PE walk with one
        // finger and look around with another.
        private final android.util.SparseBooleanArray pointers = new android.util.SparseBooleanArray();
        private float lastX;
        private float lastY;
        private boolean logsTouches;
        private long lastFingerprint;

        ScreenView() {
            super(MainActivity.this);
            setContentDescription("iOS guest display");
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        void show(int[] pixels) {
            if (frame == null) {
                frame = Bitmap.createBitmap(PIXEL_WIDTH, PIXEL_HEIGHT, Bitmap.Config.ARGB_8888);
                setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
            }
            frame.setPixels(pixels, 0, PIXEL_WIDTH, 0, 0, PIXEL_WIDTH, PIXEL_HEIGHT);
            invalidate();
            if (logsTouches) logChange(pixels);
        }

        /** Samples the picture below the status bar, whose clock changes by itself. */
        private void logChange(int[] pixels) {
            long hash = 0xcbf29ce484222325L;
            for (int y = PIXEL_HEIGHT / 16; y < PIXEL_HEIGHT; y += 3) {
                for (int x = y % 5; x < PIXEL_WIDTH; x += 5) {
                    hash = (hash ^ pixels[y * PIXEL_WIDTH + x]) * 0x100000001b3L;
                }
            }
            if (hash == lastFingerprint) return;
            lastFingerprint = hash;
            Log.v(TOUCH_TAG, "change " + SystemClock.uptimeMillis());
        }

        void clear() {
            cancelTouch();
            frame = null;
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            invalidate();
        }

        @Override
        protected void onSizeChanged(int width, int height, int previousWidth, int previousHeight) {
            float scale = Math.min((float) width / GUEST_WIDTH, (float) height / GUEST_HEIGHT);
            float left = (width - GUEST_WIDTH * scale) / 2;
            float top = (height - GUEST_HEIGHT * scale) / 2;
            bounds.set(left, top, width - left, height - top);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            if (frame != null) canvas.drawBitmap(frame, null, bounds, paint);
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            int action = event.getActionMasked();
            int index = event.getActionIndex();
            if (action == MotionEvent.ACTION_DOWN) {
                if (!running || busy || booting || bootRevealing
                        || !bounds.contains(event.getX(), event.getY())) return false;
            } else if (pointers.size() == 0 && action != MotionEvent.ACTION_POINTER_DOWN) {
                return false;
            }
            if (action == MotionEvent.ACTION_DOWN || action == MotionEvent.ACTION_POINTER_DOWN) {
                int id = event.getPointerId(index);
                if (pointers.size() > 0 || action == MotionEvent.ACTION_DOWN) {
                    if (!bounds.contains(event.getX(index), event.getY(index))) return true;
                    pointers.put(id, true);
                    sendTouch(id, 1, event.getX(index), event.getY(index), event.getEventTime());
                }
            } else if (action == MotionEvent.ACTION_MOVE) {
                for (int i = 0; i < event.getPointerCount(); i++) {
                    int id = event.getPointerId(i);
                    if (pointers.get(id)) sendTouch(id, 2, event.getX(i), event.getY(i), event.getEventTime());
                }
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP) {
                int id = event.getPointerId(index);
                if (pointers.get(id)) {
                    sendTouch(id, 6, event.getX(index), event.getY(index), event.getEventTime());
                    pointers.delete(id);
                }
                if (action == MotionEvent.ACTION_UP) performClick();
            } else if (action == MotionEvent.ACTION_CANCEL) {
                cancelTouch();
            }
            return true;
        }

        @Override
        public boolean performClick() {
            return super.performClick();
        }

        /** Ends every finger: the guest cancels all its touches at once. */
        void cancelTouch() {
            if (pointers.size() == 0) return;
            int id = pointers.keyAt(0);
            pointers.clear();
            postTouch(id, 8, lastX, lastY, SystemClock.uptimeMillis());
        }

        private void sendTouch(int finger, int phase, float x, float y, long time) {
            updateTouch(x, y, time);
            postTouch(finger, phase, lastX, lastY, time);
        }

        private void updateTouch(float x, float y, long time) {
            if (logsTouches) Log.v(TOUCH_TAG, "touch " + time);
            lastX = Math.max(0, Math.min(GUEST_WIDTH - 0.001f, (x - bounds.left) * GUEST_WIDTH / bounds.width()));
            lastY = Math.max(0, Math.min(GUEST_HEIGHT - 0.001f, (y - bounds.top) * GUEST_HEIGHT / bounds.height()));
        }

        private void postTouch(int finger, int phase, float x, float y, long time) {
            // The guest takes this while it runs. Its worker thread may be in the middle of a frame.
            NativeRuntime.nativeTouch(finger, phase, x, y, Math.max(0, SystemClock.uptimeMillis() - time));
        }
    }
}
