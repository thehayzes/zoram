package com.thehayzes.zoram;

final class NativeBridge {
    static {
        System.loadLibrary("zoram_android");
    }

    static native String request(String json);

    private NativeBridge() {}
}
