package dev.craftingtable.desk;

import android.Manifest;
import android.annotation.TargetApi;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.util.Log;
import android.view.DragAndDropPermissions;
import android.view.DragEvent;
import android.webkit.MimeTypeMap;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import java.io.IOException;
import java.security.GeneralSecurityException;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/** Connects the native Rust window to Android's file and credential services. */
public final class CraftingTableActivity extends NativeActivity {
    private static final int OPEN_DOCUMENT = 1;
    private static final int CREATE_DOCUMENT = 2;
    private static final int NOTIFICATION_PERMISSION = 3;

    static {
        System.loadLibrary("crafting_table_mobile_platform");
    }

    private final ExecutorService documents = Executors.newSingleThreadExecutor();
    private final AtomicBoolean openedFromAssistant = new AtomicBoolean();
    private int pickerRequest;
    private long pickerTicket;
    private long nextDropTicket = 1;
    private boolean openingDrop;
    private boolean previewHandlesBack;
    private Runnable unregisterPreviewBack;

    private static native void documentResult(long ticket, int fd, String name, String error);
    private static native void documentDragChanged(boolean active);
    private static native void documentDropStarted(long ticket);
    private static native void documentDropResult(long ticket, int fd, String name, String error);
    private static native void dismissPreviewFromBack();

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        handleAssistantIntent(getIntent());
        getWindow().getDecorView().setOnDragListener((view, event) -> {
            switch (event.getAction()) {
                case DragEvent.ACTION_DRAG_STARTED:
                    return event.getClipDescription() != null && !openingDrop;
                case DragEvent.ACTION_DRAG_ENTERED:
                    documentDragChanged(true);
                    return true;
                case DragEvent.ACTION_DRAG_EXITED:
                case DragEvent.ACTION_DRAG_ENDED:
                    documentDragChanged(false);
                    return true;
                case DragEvent.ACTION_DROP:
                    return dropDocument(event);
                default:
                    return true;
            }
        });
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handleAssistantIntent(intent);
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (previewHandlesBack) {
            dismissPreviewFromBack();
        } else {
            super.onBackPressed();
        }
    }

    public void setPreviewBackEnabled(boolean enabled) {
        runOnUiThread(() -> {
            if (previewHandlesBack == enabled) {
                return;
            }
            previewHandlesBack = enabled;
            if (Build.VERSION.SDK_INT >= 33) {
                if (enabled) {
                    unregisterPreviewBack = registerPreviewBack();
                } else if (unregisterPreviewBack != null) {
                    unregisterPreviewBack.run();
                    unregisterPreviewBack = null;
                }
            }
        });
    }

    @TargetApi(33)
    private Runnable registerPreviewBack() {
        OnBackInvokedDispatcher dispatcher = getOnBackInvokedDispatcher();
        OnBackInvokedCallback callback = CraftingTableActivity::dismissPreviewFromBack;
        dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
        return () -> dispatcher.unregisterOnBackInvokedCallback(callback);
    }

    @Override
    protected void onResume() {
        super.onResume();
        AssistantNotificationJob.foreground = true;
        documents.execute(() -> AssistantNotificationJob.updateSchedule(this));
    }

    @Override
    protected void onPause() {
        AssistantNotificationJob.foreground = false;
        super.onPause();
    }

    private void handleAssistantIntent(Intent intent) {
        if (intent != null && AssistantNotificationJob.OPEN_ASSISTANT.equals(intent.getAction())) {
            openedFromAssistant.set(true);
        }
    }

    public boolean takeAssistantNotificationOpen() {
        return openedFromAssistant.getAndSet(false);
    }

    public void notifyAssistant(String notification) {
        AssistantNotificationJob.show(this, notification);
    }

    public void enableAssistantNotifications() {
        runOnUiThread(() -> {
            if (Build.VERSION.SDK_INT >= 33
                    && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                            != android.content.pm.PackageManager.PERMISSION_GRANTED
                    && !getPreferences(MODE_PRIVATE).getBoolean("asked_notifications", false)) {
                getPreferences(MODE_PRIVATE).edit().putBoolean("asked_notifications", true).apply();
                requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, NOTIFICATION_PERMISSION);
            } else {
                Intent settings = new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                        .putExtra(Settings.EXTRA_APP_PACKAGE, getPackageName());
                try {
                    startActivity(settings);
                } catch (ActivityNotFoundException ignored) {
                    return;
                }
            }
        });
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(request, permissions, results);
        if (request == NOTIFICATION_PERMISSION) {
            documents.execute(() -> AssistantNotificationJob.updateSchedule(this));
        }
    }

    private boolean dropDocument(DragEvent event) {
        ClipData clip = event.getClipData();
        if (openingDrop || clip == null || clip.getItemCount() == 0) {
            return false;
        }
        long ticket = nextDropTicket++;
        if (clip.getItemCount() != 1) {
            documentDropStarted(ticket);
            documentDropResult(ticket, -1, null, "一次可添加一个附件。");
            return true;
        }
        Uri uri = clip.getItemAt(0).getUri();
        if (uri == null || !"content".equals(uri.getScheme())) {
            return false;
        }
        documentDropStarted(ticket);
        DragAndDropPermissions permission = requestDragAndDropPermissions(event);
        openingDrop = true;
        documents.execute(() -> openDroppedDocument(ticket, uri, permission));
        return true;
    }

    private void openDroppedDocument(long ticket, Uri uri, DragAndDropPermissions permission) {
        try (ParcelFileDescriptor file = getContentResolver().openFileDescriptor(uri, "r")) {
            if (file == null) {
                throw new IOException("Document provider declined the request");
            }
            documentDropResult(ticket, file.getFd(), displayName(uri), null);
        } catch (IOException | RuntimeException error) {
            documentDropResult(ticket, -1, null, "无法读取拖入的文件。");
        } finally {
            runOnUiThread(() -> {
                if (permission != null) {
                    permission.release();
                }
                openingDrop = false;
            });
        }
    }

    public String cachePath() {
        return getCacheDir().getAbsolutePath();
    }

    public String filesPath() {
        return getFilesDir().getAbsolutePath();
    }

    public boolean openBrowser(String address) {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(address)));
            return true;
        } catch (ActivityNotFoundException | SecurityException error) {
            return false;
        }
    }

    public void requestDocument(long ticket, String outputName) {
        runOnUiThread(() -> launchPicker(ticket, outputName));
    }

    private void launchPicker(long ticket, String outputName) {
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
            intent.setType("*/*");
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
        try {
            String mime = getContentResolver().getType(uri);
            String extension = MimeTypeMap.getSingleton().getExtensionFromMimeType(mime);
            if (extension != null) {
                return "文件." + extension;
            }
        } catch (RuntimeException ignored) {
            // An external provider may only grant access to file data.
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

    public byte[] loadLocal(String record) throws GeneralSecurityException, IOException {
        return LocalRecords.load(this, record);
    }

    public void storeLocal(String record, byte[] payload) throws GeneralSecurityException, IOException {
        LocalRecords.store(this, record, payload);
        if ("connection".equals(record)) {
            AssistantNotificationJob.updateSchedule(this);
        }
    }
}
