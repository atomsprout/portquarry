package dev.portquarry.android;

import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.view.View;
import android.view.animation.PathInterpolator;

import java.io.IOException;
import java.io.InputStream;

/** Fade the PortQuarry logo into the first guest frame. */
final class BootView extends View {
    private static final long REVEAL_MS = 900;
    private static final float GROWTH = 0.55f;
    // Keep these in step with BootScreen.swift. OldOS uses a 100-point artwork
    // frame on a 414-point-wide screen, centered on both axes.
    private static final float ARTWORK_WIDTH = 100f / 414f;
    private static final float ARTWORK_ASPECT = 1f;
    private static final float VERTICAL_CENTER = 0.5f;
    // Match the welcome page's app-icon mask: a 19-point corner on an 84-point
    // icon, drawn with Apple's continuous rounded-rectangle proportions.
    private static final float APP_ICON_CORNER_RATIO = 19f / 84f;

    private final Paint bitmapPaint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
    private final Paint backgroundPaint = new Paint();
    private final RectF bounds = new RectF();
    private final RectF artworkBounds = new RectF();
    private final Path clip = new Path();
    private final Bitmap logo;
    private ValueAnimator reveal;
    private boolean dark = true;
    private float progress;

    BootView(Context context) {
        super(context);
        logo = load(context, "boot_logo.png");
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        setVisibility(GONE);
    }

    private static Bitmap load(Context context, String name) {
        try (InputStream input = context.getAssets().open(name)) {
            return BitmapFactory.decodeStream(input);
        } catch (IOException error) {
            return null;
        }
    }

    /** Shows the logo at its resting size, ready for the guest to start. */
    void showBoot(boolean dark) {
        cancelReveal();
        this.dark = dark;
        progress = 0f;
        setVisibility(VISIBLE);
        invalidate();
    }

    /** Grows and fades the logo into the first guest frame, then calls `finished`. */
    void startReveal(Runnable finished) {
        cancelReveal();
        ValueAnimator animation = ValueAnimator.ofFloat(0f, 1f);
        animation.setDuration(REVEAL_MS);
        animation.setInterpolator(new PathInterpolator(0.42f, 0f, 0.58f, 1f));
        animation.addUpdateListener(value -> {
            progress = (float) value.getAnimatedValue();
            invalidate();
        });
        animation.addListener(new AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(Animator animator) {
                if (reveal != animator) return;
                reveal = null;
                progress = 1f;
                setVisibility(GONE);
                if (finished != null) finished.run();
            }
        });
        reveal = animation;
        animation.start();
    }

    /** Stops an appearance or navigation change from leaving a half-faded logo. */
    void hideBoot() {
        cancelReveal();
        progress = 0f;
        setVisibility(GONE);
    }

    private void cancelReveal() {
        ValueAnimator running = reveal;
        reveal = null;
        if (running != null) running.cancel();
    }

    @Override
    protected void onSizeChanged(int width, int height, int previousWidth, int previousHeight) {
        super.onSizeChanged(width, height, previousWidth, previousHeight);
        float scale = Math.min((float) width / MainActivity.GUEST_WIDTH,
            (float) height / MainActivity.GUEST_HEIGHT);
        float left = (width - MainActivity.GUEST_WIDTH * scale) / 2f;
        float top = (height - MainActivity.GUEST_HEIGHT * scale) / 2f;
        bounds.set(left, top, width - left, height - top);
    }

    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float visibility = 1f - progress;
        if (visibility <= 0f) return;
        backgroundPaint.setColor(dark ? Color.BLACK : Color.WHITE);
        backgroundPaint.setAlpha(Math.round(255f * visibility));
        canvas.drawRect(0, 0, getWidth(), getHeight(), backgroundPaint);

        if (logo == null || bounds.isEmpty()) return;
        float width = Math.min(bounds.width() * ARTWORK_WIDTH, 300f);
        float height = width * ARTWORK_ASPECT;
        float centerX = bounds.centerX();
        float centerY = bounds.top + bounds.height() * VERTICAL_CENTER;
        bitmapPaint.setAlpha(Math.round(255f * visibility));
        canvas.save();
        canvas.translate(centerX, centerY);
        canvas.scale(1f + GROWTH * progress, 1f + GROWTH * progress);
        artworkBounds.set(-width / 2f, -height / 2f, width / 2f, height / 2f);
        clip.reset();
        clip.addRoundRect(artworkBounds, width * APP_ICON_CORNER_RATIO, width * APP_ICON_CORNER_RATIO,
            Path.Direction.CW);
        canvas.clipPath(clip);
        canvas.drawBitmap(logo, null, artworkBounds, bitmapPaint);
        canvas.restore();
    }
}
