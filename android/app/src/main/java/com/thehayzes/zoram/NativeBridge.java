package com.thehayzes.zoram;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

final class NativeBridge {
    private static final String KEY_ALIAS = "zoram.credentials.v1";
    private static final int NONCE_BYTES = 12;

    static {
        System.loadLibrary("zoram_android");
    }

    static native String request(String json);

    private static synchronized SecretKey credentialKey(boolean create) throws GeneralSecurityException, IOException {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        SecretKey key = (SecretKey) store.getKey(KEY_ALIAS, null);
        if (key == null && create) {
            KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
            generator.init(new KeyGenParameterSpec.Builder(KEY_ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .build());
            key = generator.generateKey();
        }
        if (key == null) throw new GeneralSecurityException("Android Keystore key is unavailable");
        return key;
    }

    static byte[] seal(String context, byte[] plaintext) throws GeneralSecurityException, IOException {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, credentialKey(true));
        cipher.updateAAD(context.getBytes(StandardCharsets.UTF_8));
        byte[] nonce = cipher.getIV();
        if (nonce.length != NONCE_BYTES) throw new GeneralSecurityException("Unexpected encryption nonce");
        byte[] ciphertext = cipher.doFinal(plaintext);
        byte[] result = new byte[1 + NONCE_BYTES + ciphertext.length];
        result[0] = 1;
        System.arraycopy(nonce, 0, result, 1, NONCE_BYTES);
        System.arraycopy(ciphertext, 0, result, 1 + NONCE_BYTES, ciphertext.length);
        return result;
    }

    static byte[] unseal(String context, byte[] input) throws GeneralSecurityException, IOException {
        if (input.length < 1 + NONCE_BYTES + 16 || input[0] != 1) {
            throw new GeneralSecurityException("Invalid encrypted credential");
        }
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, credentialKey(false),
                new GCMParameterSpec(128, input, 1, NONCE_BYTES));
        cipher.updateAAD(context.getBytes(StandardCharsets.UTF_8));
        return cipher.doFinal(input, 1 + NONCE_BYTES, input.length - 1 - NONCE_BYTES);
    }

    private NativeBridge() {}
}
