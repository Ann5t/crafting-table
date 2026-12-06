package dev.antou.desk;

import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;
import android.webkit.MimeTypeMap;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.security.GeneralSecurityException;
import java.security.Key;
import java.security.KeyStore;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Connects the native Rust window to Android's document picker and Keystore. */
public final class AntouActivity extends NativeActivity {
    private static final int OPEN_DOCUMENT = 1;
    private static final int CREATE_DOCUMENT = 2;
    private static final String KEYSTORE = "AndroidKeyStore";
    private static final String KEY_ALIAS = "dev.antou.desk.settings.v1";
    private static final String SETTINGS_KEY = "settings.v1";
    private static final String CIPHER = "AES/GCM/NoPadding";
    private static final int IV_LENGTH = 12;
    private static final int AUTH_TAG_BITS = 128;

    static {
        System.loadLibrary("antou_mobile_platform");
    }

    private final ExecutorService documents = Executors.newSingleThreadExecutor();
    private int pickerRequest;
    private long pickerTicket;

    private static native void documentResult(long ticket, int fd, String name, String error);

    public String cachePath() {
        return getCacheDir().getAbsolutePath();
    }

    public void requestDocument(long ticket, String outputName, boolean pdfOnly) {
        runOnUiThread(() -> launchPicker(ticket, outputName, pdfOnly));
    }

    private void launchPicker(long ticket, String outputName, boolean pdfOnly) {
        if (isFinishing() || isDestroyed() || pickerTicket != 0) {
            documentResult(ticket, -1, null, "文件选择器暂不可用。");
            return;
        }
        boolean writing = outputName != null;
        Intent intent = new Intent(writing ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        if (writing) {
            intent.setType(mimeType(outputName));
            intent.putExtra(Intent.EXTRA_TITLE, outputName);
        } else {
            intent.setType(pdfOnly ? "application/pdf" : "*/*");
        }
        pickerTicket = ticket;
        pickerRequest = writing ? CREATE_DOCUMENT : OPEN_DOCUMENT;
        try {
            startActivityForResult(intent, pickerRequest);
        } catch (ActivityNotFoundException | SecurityException error) {
            finishPicker(ticket, null, null, "无法打开系统文件选择器。");
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (pickerTicket == 0 || requestCode != pickerRequest) {
            return;
        }
        pickerRequest = 0;
        long ticket = pickerTicket;
        Uri uri = (resultCode == RESULT_OK && data != null) ? data.getData() : null;
        if (uri == null) {
            finishPicker(ticket, null, null, null);
            return;
        }
        boolean writing = requestCode == CREATE_DOCUMENT;
        documents.execute(() -> openPickedDocument(ticket, uri, writing));
    }

    private void openPickedDocument(long ticket, Uri uri, boolean writing) {
        String name = writing ? "" : displayName(uri);
        try {
            ParcelFileDescriptor file = getContentResolver().openFileDescriptor(uri, writing ? "wt" : "r");
            if (file == null) {
                throw new IOException("Document provider declined the request");
            }
            runOnUiThread(() -> finishPicker(ticket, file, name, null));
        } catch (IOException | RuntimeException error) {
            String message = writing ? "无法写入所选位置。" : "无法读取所选文件。";
            runOnUiThread(() -> finishPicker(ticket, null, null, message));
        }
    }

    private void finishPicker(long ticket, ParcelFileDescriptor descriptor, String name, String error) {
        try (ParcelFileDescriptor file = descriptor) {
            if (pickerTicket != ticket) {
                return;
            }
            pickerTicket = 0;
            pickerRequest = 0;
            documentResult(ticket, file == null ? -1 : file.getFd(), name, error);
        } catch (IOException ignored) {
            Log.w("Crafting Table", "Could not close the picker descriptor");
        }
    }

    @Override
    protected void onDestroy() {
        if (pickerTicket != 0) {
            finishPicker(pickerTicket, null, null, null);
        }
        documents.shutdown();
        super.onDestroy();
    }

    private String displayName(Uri uri) {
        try (Cursor row = getContentResolver().query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (row != null && row.moveToFirst() && row.getColumnCount() > 0) {
                String name = row.getString(0);
                if (name != null && !name.trim().isEmpty()) {
                    return name;
                }
            }
        } catch (RuntimeException ignored) {
            // Some providers grant access to file data without providing metadata.
        }
        return "文件";
    }

    private static String mimeType(String name) {
        int dot = name.lastIndexOf('.');
        if (dot >= 0) {
            String extension = name.substring(dot + 1).toLowerCase(Locale.ROOT);
            String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension);
            if (type != null) {
                return type;
            }
        }
        return "application/octet-stream";
    }

    public synchronized byte[] loadLocal(String record) throws GeneralSecurityException, IOException {
        String stored = settings().getString(storageKey(record), null);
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

    public synchronized void storeLocal(String record, byte[] payload) throws GeneralSecurityException, IOException {
        SharedPreferences.Editor settings = settings().edit();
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
            default: throw new IllegalArgumentException("Unknown local record");
        }
    }

    private SharedPreferences settings() {
        return getSharedPreferences("antou", MODE_PRIVATE);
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
