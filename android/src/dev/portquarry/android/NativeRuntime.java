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

    static native void nativeImport(int fd, String destination) throws IOException;
    static native void nativeInstallIpsw(int fd, String key, String destination, String scratch,
                                         InstallProgress progress) throws IOException;
    static native void nativeOpenHome(String firmwareRoot, String archive, String scratch, String data,
                                      boolean network) throws IOException;
    static native boolean nativeOpenApplication(String firmwareRoot, int fd, String scratch,
                                                String data, boolean network) throws IOException;
    static native void nativeOpenSystemApp(String firmwareRoot, String data, String identifier,
                                           boolean network, String url) throws IOException;
    static native boolean nativeOpenShortcut(String identifier, boolean network, String url) throws IOException;
    static native boolean nativeRender(int timeoutMillis, int[] pixels) throws IOException;
    static native void nativeTouch(int phase, float x, float y, long ageMillis);
    static native boolean nativeWantsCamera();
    static native void nativeCameraFrame(int width, int height, int rotation,
                                         ByteBuffer y, int yRow, int yPixel,
                                         ByteBuffer u, int uRow, int uPixel,
                                         ByteBuffer v, int vRow, int vPixel);
    static native void nativeClearCamera();
    static native boolean nativeReturnHome() throws IOException;
    static native void nativeSetSound(boolean enabled);
    static native void nativeClose();
}
