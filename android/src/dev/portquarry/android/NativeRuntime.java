package dev.portquarry.android;

import java.io.IOException;
import java.nio.ByteBuffer;

final class NativeRuntime {
    static {
        System.loadLibrary("portquarry_mobile");
    }

    private NativeRuntime() {}

    interface InstallProgress {
        void update(int stage, double fraction);
    }

    static native void nativeValidateIpa(String application) throws IOException;
    static native void nativeImport(int fd, String destination) throws IOException;
    static native void nativeInstallIpsw(int fd, String key, String destination, String scratch,
                                         InstallProgress progress) throws IOException;
    static native void nativeOpenHome(String firmwareRoot, String[] archives, String scratch, String data,
                                      String documents, boolean network) throws IOException;
    /** Adds an imported app to the running Home screen. */
    static native void nativeInstallApplication(String archive, String scratch, String documents) throws IOException;
    /** Takes an imported app off the running Home screen; false when it was not on it. */
    static native boolean nativeUninstallApplication(String archive) throws IOException;
    static native String[] nativeAppFiles(String operation, String volume, String storage,
        String identifier, String path, String other) throws IOException;
    static native String[] nativeAppDetails(String application, String volume, String storage) throws IOException;
    static native String nativeAppDataChange(int action, String volume, String storage, String identifier)
        throws IOException;
    /** Writes every guest record and imported app archive to output. Stop the guest first. */
    static native String nativeExportAll(String volume, String documents, String output, String version)
        throws IOException;
    /** Replaces every guest record and imported app archive with a backup. Stop the guest first. */
    static native String nativeImportAll(String volume, String documents, String archive)
        throws IOException;

    /** The imported app SpringBoard was asked to delete, or null. */
    static native String nativeTakeApplicationRemoval();
    static native boolean nativeOpenApplication(String firmwareRoot, int fd, String scratch,
                                                String data, boolean network) throws IOException;
    static native void nativeOpenSystemApp(String firmwareRoot, String data, String identifier,
                                           boolean network, String url) throws IOException;
    static native boolean nativeOpenShortcut(String identifier, boolean network, String url) throws IOException;
    /** JIT status of the visible process at its last frame, active (1), inactive (0), or unknown (-1). */
    static native int nativeFrameJit();
    static native boolean nativeRender(int timeoutMillis, int[] pixels) throws IOException;
    /** May be called from any thread. */
    static native void nativeTouch(int finger, int phase, float x, float y, long ageMillis);
    static native boolean nativeWantsCamera();
    /** An accelerometer reading in g along the guest screen: x right, y up, z out of the screen. */
    static native void nativeAcceleration(float x, float y, float z);
    /** The device's orientation as a UIDeviceOrientation, 1 to 6. */
    static native void nativeOrientation(int orientation);
    /** The battery level in percent and the power source: 0 unplugged, 1 charging, 2 full. */
    static native void nativeBattery(int level, int state);
    /** Seconds between the readings the guest in front wants, or 0 when it wants none. */
    static native double nativeAccelerometerInterval();
    /** Whether the guest in front set UIApplication's idleTimerDisabled, so the screen stays on. */
    static native boolean nativeGuestWantsScreenOn();
    /** A gyroscope reading in radians a second about the guest screen's axes. */
    static native void nativeRotation(float x, float y, float z);
    /** Seconds between the gyroscope readings the guest in front wants, or 0 for none. */
    static native double nativeGyroInterval();

    static native void nativeMagneticField(float x, float y, float z);

    static native double nativeMagnetometerInterval();
    static native void nativeCameraFrame(int width, int height, int rotation,
                                         ByteBuffer y, int yRow, int yPixel,
                                         ByteBuffer u, int uRow, int uPixel,
                                         ByteBuffer v, int vRow, int vPixel);
    static native void nativeClearCamera();
    static native boolean nativeReturnHome() throws IOException;
    static native void nativeSetSound(boolean enabled);
    /** Turns Guest network access on or off while the guest runs. */
    static native void nativeSetNetwork(boolean enabled);
    /** Any thread. How many times iOS 6 tried to use the network while Guest network access was off. */
    static native long nativeBlockedNetworkAttempts();
    /** Any thread. Selects the original window server or bitmaps for system apps. */
    static native void nativeSetWindowServer(boolean enabled);
    static native void nativeSetForeground(boolean foreground);
    /** Ends the app that waits behind the Home screen, to give its memory back. */
    static native void nativeReleaseSuspended();
    static native void nativeClose();
    static native boolean nativeDiagnosticsStart(String path);
    static native void nativeDiagnosticsStop();
    /** Starts the crash record; returns the report the previous launch left, or null. */
    static native String nativeCrashInstall(String directory, String header);
    static native void nativeCrashNote(String message, boolean fatal);
    static native void nativeCrashTest(String kind);
    /** What iOS 6 apps have played since the first call, by audio path; empty when nothing. */
    static native String nativeAudioSummary();
}
