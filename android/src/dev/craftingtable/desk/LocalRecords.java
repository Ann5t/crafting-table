package dev.craftingtable.desk;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.security.GeneralSecurityException;
import java.security.Key;
import java.security.KeyStore;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Shared access to the device's protected connection and draft records. */
final class LocalRecords {
    private static final String KEYSTORE = "AndroidKeyStore";
    private static final String KEY_ALIAS = "dev.craftingtable.desk.settings.v1";
    private static final String SETTINGS_KEY = "settings.v1";
    private static final String CIPHER = "AES/GCM/NoPadding";
    private static final int IV_LENGTH = 12;
    private static final int AUTH_TAG_BITS = 128;

    static synchronized byte[] load(Context context, String record) throws GeneralSecurityException, IOException {
        String stored = settings(context).getString(storageKey(record), null);
        if (stored == null) {
            return null;
        }
        ByteBuffer encoded = ByteBuffer.wrap(Base64.decode(stored, Base64.NO_WRAP));
        if (encoded.remaining() < IV_LENGTH + AUTH_TAG_BITS / Byte.SIZE) {
            throw new IOException("Stored local data is incomplete");
        }
        byte[] iv = new byte[IV_LENGTH];
        encoded.get(iv);
        byte[] encrypted = new byte[encoded.remaining()];
        encoded.get(encrypted);
        Cipher cipher = Cipher.getInstance(CIPHER);
        cipher.init(Cipher.DECRYPT_MODE, secretKey(false), new GCMParameterSpec(AUTH_TAG_BITS, iv));
        return cipher.doFinal(encrypted);
    }

    static synchronized void store(Context context, String record, byte[] payload) throws GeneralSecurityException, IOException {
        SharedPreferences.Editor settings = settings(context).edit();
        if (payload == null) {
            settings.remove(storageKey(record));
        } else {
            Cipher cipher = Cipher.getInstance(CIPHER);
            cipher.init(Cipher.ENCRYPT_MODE, secretKey(true));
            byte[] iv = cipher.getIV();
            if (iv.length != IV_LENGTH) {
                throw new GeneralSecurityException("Invalid IV from Android Keystore");
            }
            byte[] encrypted = cipher.doFinal(payload);
            byte[] stored = ByteBuffer.allocate(iv.length + encrypted.length).put(iv).put(encrypted).array();
            settings.putString(storageKey(record), Base64.encodeToString(stored, Base64.NO_WRAP));
        }
        if (!settings.commit()) {
            throw new IOException("Could not save local data");
        }
    }

    private static String storageKey(String record) {
        switch (record) {
            case "connection": return SETTINGS_KEY;
            case "drafts": return "drafts.v1";
            case "client-identity": return "client-identity.v1";
            default: throw new IllegalArgumentException("Unknown local record");
        }
    }

    private static SharedPreferences settings(Context context) {
        return context.getSharedPreferences("crafting_table", Context.MODE_PRIVATE);
    }

    private static SecretKey secretKey(boolean create) throws GeneralSecurityException, IOException {
        KeyStore keyStore = KeyStore.getInstance(KEYSTORE);
        keyStore.load(null);
        Key existing = keyStore.getKey(KEY_ALIAS, null);
        if (existing instanceof SecretKey) {
            return (SecretKey) existing;
        }
        if (!create) {
            throw new GeneralSecurityException("Connection settings key is unavailable");
        }
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE);
        generator.init(new KeyGenParameterSpec.Builder(KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build());
        return generator.generateKey();
    }
}
