package dev.portquarry.android;

import android.content.Context;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.Handler;

/**
 * Feeds the guest the device's motion from the accelerometer: the orientation, worked out as
 * backboardd does on an iPhone, and the readings themselves while the app in front asks for them.
 * It also passes on the gyroscope and magnetometer while the app reads them through Core Motion or wants
 * headings from Core Location; Android's magnetometer already leaves out the phone's own magnetism, as a
 * compass needs. The activity stays in portrait, so the device's axes are the guest screen's.
 */
final class MotionFeed implements SensorEventListener {
    /** Readings for the orientation alone: about five a second. */
    private static final int ORIENTATION_PERIOD_US = 200_000;

    private final SensorManager manager;
    private final Sensor accelerometer;
    private final Sensor gyroscope;
    private final Sensor magnetometer;
    private final Handler worker;
    /** The gyroscope's sampling period, or 0 while the guest doesn't want it. */
    private int gyroPeriod;
    private final SensorEventListener gyroListener = new SensorEventListener() {
        @Override
        public void onSensorChanged(SensorEvent event) {
            // Android and iOS both report radians a second, counterclockwise about the same axes.
            NativeRuntime.nativeRotation(event.values[0], event.values[1], event.values[2]);
        }

        @Override
        public void onAccuracyChanged(Sensor sensor, int accuracy) {
        }
    };
    /** The magnetometer's sampling period, or 0 while the guest doesn't want it. */
    private int fieldPeriod;
    private final SensorEventListener fieldListener = new SensorEventListener() {
        @Override
        public void onSensorChanged(SensorEvent event) {
            // Both report microtesla along the same axes.
            NativeRuntime.nativeMagneticField(event.values[0], event.values[1], event.values[2]);
        }

        @Override
        public void onAccuracyChanged(Sensor sensor, int accuracy) {
        }
    };
    /** The sampling period registered, or 0 while stopped. */
    private int period;
    /** Seconds between the readings the guest wants, or 0. */
    private double wanted;
    private int orientation;

    MotionFeed(Context context, Handler worker) {
        this.worker = worker;
        manager = context.getSystemService(SensorManager.class);
        accelerometer = manager == null ? null : manager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER);
        gyroscope = manager == null ? null : manager.getDefaultSensor(Sensor.TYPE_GYROSCOPE);
        magnetometer = manager == null ? null : manager.getDefaultSensor(Sensor.TYPE_MAGNETIC_FIELD);
    }

    /**
     * Runs on the guest worker with how often the guest wants accelerometer, gyroscope and
     * magnetometer readings, in seconds (0 for none).
     */
    void update(double interval, double gyroInterval, double fieldInterval) {
        // Device motion reads the gyroscope at 200 Hz.
        int gyroNeeded = gyroInterval > 0 && gyroscope != null
                ? (int) Math.max(5_000, Math.min(1_000_000, gyroInterval * 1e6)) : 0;
        int fieldNeeded = fieldInterval > 0 && magnetometer != null
                ? (int) Math.max(10_000, Math.min(1_000_000, fieldInterval * 1e6)) : 0;
        if (fieldNeeded != fieldPeriod) {
            manager.unregisterListener(fieldListener);
            fieldPeriod = fieldNeeded;
            if (fieldPeriod > 0) manager.registerListener(fieldListener, magnetometer, fieldPeriod, worker);
        }
        if (gyroNeeded != gyroPeriod) {
            manager.unregisterListener(gyroListener);
            gyroPeriod = gyroNeeded;
            if (gyroPeriod > 0) manager.registerListener(gyroListener, gyroscope, gyroPeriod, worker);
        }
        wanted = interval;
        int needed = interval > 0 ? (int) Math.max(10_000, Math.min(ORIENTATION_PERIOD_US, interval * 1e6))
                : ORIENTATION_PERIOD_US;
        if (accelerometer == null || needed == period) return;
        manager.unregisterListener(this);
        period = needed;
        manager.registerListener(this, accelerometer, period, worker);
    }

    void stop() {
        if (manager != null) {
            manager.unregisterListener(this);
            manager.unregisterListener(gyroListener);
            manager.unregisterListener(fieldListener);
        }
        period = 0;
        gyroPeriod = 0;
        fieldPeriod = 0;
    }

    @Override
    public void onSensorChanged(SensorEvent event) {
        // Android measures the force holding the device up in m/s²; iOS measures gravity in g.
        float x = -event.values[0] / SensorManager.GRAVITY_EARTH;
        float y = -event.values[1] / SensorManager.GRAVITY_EARTH;
        float z = -event.values[2] / SensorManager.GRAVITY_EARTH;
        int turned = orientation(x, y, z, orientation);
        if (turned != orientation) {
            orientation = turned;
            NativeRuntime.nativeOrientation(orientation);
        }
        if (wanted > 0) NativeRuntime.nativeAcceleration(x, y, z);
    }

    @Override
    public void onAccuracyChanged(Sensor sensor, int accuracy) {
    }

    /**
     * The UIDeviceOrientation for a reading in g: portrait 1, upside down 2, landscape left 3
     * (home button on the right), landscape right 4, face up 5, face down 6. A tilt between two
     * keeps the last one, so the orientation does not flicker.
     */
    static int orientation(float x, float y, float z, int last) {
        if (z < -0.85f) return 5;
        if (z > 0.85f) return 6;
        float across = Math.abs(x), along = Math.abs(y);
        if (along > across + 0.2f) return y < 0 ? 1 : 2;
        if (across > along + 0.2f) return x < 0 ? 3 : 4;
        return last == 0 ? 1 : last;
    }
}
