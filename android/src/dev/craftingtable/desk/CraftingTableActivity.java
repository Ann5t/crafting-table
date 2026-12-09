package dev.craftingtable.desk;

import android.Manifest;
import android.annotation.TargetApi;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.util.Log;
import android.view.DragAndDropPermissions;
import android.view.DragEvent;
import android.webkit.MimeTypeMap;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import java.io.File;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/** Connects the native Rust window to Android's file and credential services. */
public final class CraftingTableActivity extends NativeActivity {
    private static final int OPEN_DOCUMENT = 1;
    private static final int CREATE_DOCUMENT = 2;
    private static final int NOTIFICATION_PERMISSION = 3;
    private static final int CAPTURE_PHOTO = 4;
    private static final int CAPTURE_GRANT =
            Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;

    static {
        System.loadLibrary("crafting_table_mobile_platform");
    }

    private final ExecutorService documents = Executors.newSingleThreadExecutor();
    private final AtomicBoolean openedFromAssistant = new AtomicBoolean();
    private int pickerRequest;
    private long pickerTicket;
    private int pickerLimit;
    private File captureFile;
    private int importLimit;
    private long nextDropTicket = 1;
    private boolean openingDrop;
    private boolean openingShare;
    private Intent pendingShare;
    private boolean previewHandlesBack;
    private Runnable unregisterPreviewBack;

    private static native void documentResult(long ticket, int[] descriptors, String[] names, String error);
    private static native void documentDragChanged(boolean active);
    private static native void documentDropStarted(long ticket);
    private static native void documentDropResult(long ticket, int[] descriptors, String[] names, String error);
    private static native void sharedDocumentsResult(int[] descriptors, String[] names, String error);
    private static native void dismissPreviewFromBack();

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        handleAssistantIntent(getIntent());
        if (state == null) {
            handleShareIntent(getIntent());
        }
        getWindow().getDecorView().setOnDragListener((view, event) -> {
            switch (event.getAction()) {
                case DragEvent.ACTION_DRAG_STARTED:
                    return event.getClipDescription() != null && importLimit > 0 && !openingDrop;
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
        handleShareIntent(intent);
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

    public void setDocumentImportLimit(int maximum) {
        runOnUiThread(() -> {
            importLimit = maximum;
            Intent share = pendingShare;
            pendingShare = null;
            handleShareIntent(share);
        });
    }

    @SuppressWarnings("deprecation")
    private static List<Uri> sharedUris(Intent intent, int maximum) {
        List<Uri> uris = new ArrayList<>();
        if (Intent.ACTION_SEND_MULTIPLE.equals(intent.getAction())) {
            ArrayList<Uri> streams = intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            if (streams != null) {
                if (streams.size() > maximum) {
                    throw new IllegalArgumentException("一次最多添加 " + maximum + " 个文件。");
                }
                for (Uri uri : streams) {
                    addDocumentUri(uris, uri);
                }
            }
        } else {
            Uri stream = intent.getParcelableExtra(Intent.EXTRA_STREAM);
            if (stream != null) {
                addDocumentUri(uris, stream);
            }
        }
        return uris.isEmpty() ? documentUris(intent.getClipData(), intent.getData(), maximum) : uris;
    }

    private void handleShareIntent(Intent intent) {
        if (intent == null || !(Intent.ACTION_SEND.equals(intent.getAction())
                || Intent.ACTION_SEND_MULTIPLE.equals(intent.getAction()))) {
            return;
        }
        // The activity can be launched before the Rust window has registered its listener.
        if (importLimit == 0) {
            pendingShare = intent;
            return;
        }
        if (openingShare) {
            sharedDocumentsResult(null, null, "请先完成当前的文件导入。");
            return;
        }
        List<Uri> uris;
        try {
            uris = sharedUris(intent, importLimit);
            for (Uri uri : uris) {
                if (checkUriPermission(uri, Process.myPid(), Process.myUid(),
                        Intent.FLAG_GRANT_READ_URI_PERMISSION) != PackageManager.PERMISSION_GRANTED) {
                    sharedDocumentsResult(null, null, "没有获得所分享文件的读取权限。");
                    return;
                }
            }
        } catch (IllegalArgumentException error) {
            sharedDocumentsResult(null, null, error.getMessage());
            return;
        } catch (RuntimeException error) {
            sharedDocumentsResult(null, null, "无法识别所分享的文件。");
            return;
        }
        openingShare = true;
        documents.execute(() -> {
            try {
                openDocuments(uris, false, "无法读取所分享的文件。", CraftingTableActivity::sharedDocumentsResult);
            } finally {
                runOnUiThread(() -> openingShare = false);
            }
        });
    }

    private boolean dropDocument(DragEvent event) {
        if (openingDrop || importLimit < 1) {
            return false;
        }
        long ticket = nextDropTicket++;
        documentDropStarted(ticket);
        List<Uri> uris;
        DragAndDropPermissions permission;
        try {
            uris = documentUris(event.getClipData(), null, importLimit);
            permission = requestDragAndDropPermissions(event);
        } catch (IllegalArgumentException error) {
            documentDropResult(ticket, null, null, error.getMessage());
            return true;
        } catch (SecurityException error) {
            documentDropResult(ticket, null, null, "无法获得拖入文件的读取权限。");
            return true;
        }
        openingDrop = true;
        documents.execute(() -> {
            try {
                openDocuments(uris, false, "无法读取拖入的文件。",
                        (descriptors, names, error) -> documentDropResult(ticket, descriptors, names, error));
            } finally {
                runOnUiThread(() -> {
                    if (permission != null) {
                        permission.release();
                    }
                    openingDrop = false;
                });
            }
        });
        return true;
    }

    private static List<Uri> documentUris(ClipData clip, Uri data, int maximum) {
        List<Uri> uris = new ArrayList<>();
        int count = clip == null ? 0 : clip.getItemCount();
        if (count > maximum) {
            throw new IllegalArgumentException("一次最多添加 " + maximum + " 个文件。");
        }
        for (int index = 0; index < count; index++) {
            ClipData.Item item = clip.getItemAt(index);
            Uri uri = item.getUri();
            if (uri == null && item.getIntent() != null) {
                uri = item.getIntent().getData();
            }
            addDocumentUri(uris, uri);
        }
        if (uris.isEmpty()) {
            addDocumentUri(uris, data);
        }
        return uris;
    }

    private static void addDocumentUri(List<Uri> uris, Uri uri) {
        if (uri == null || !"content".equals(uri.getScheme()) || uri.getAuthority() == null) {
            throw new IllegalArgumentException("没有收到可读取的文件。请尝试系统文件选择器。");
        }
        if (!uris.contains(uri)) {
            uris.add(uri);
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

    public boolean hasCameraCapture() {
        return new Intent(MediaStore.ACTION_IMAGE_CAPTURE).resolveActivity(getPackageManager()) != null;
    }

    public void requestPhoto(long ticket) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || pickerTicket != 0) {
                documentResult(ticket, null, null, "请先完成当前的文件选择。");
                return;
            }
            pickerTicket = ticket;
            pickerRequest = CAPTURE_PHOTO;
            try {
                captureFile = CaptureProvider.createFile(this);
                Uri uri = CaptureProvider.uri(this, captureFile);
                Intent intent = new Intent(MediaStore.ACTION_IMAGE_CAPTURE);
                intent.putExtra(MediaStore.EXTRA_OUTPUT, uri);
                intent.setClipData(ClipData.newRawUri("photo", uri));
                intent.addFlags(CAPTURE_GRANT);
                startActivityForResult(intent, CAPTURE_PHOTO);
            } catch (ActivityNotFoundException | SecurityException | IOException error) {
                discardCapture();
                finishPicker(ticket, "无法打开系统相机。");
            }
        });
    }

    private void discardCapture() {
        if (captureFile != null) {
            revokeUriPermission(CaptureProvider.uri(this, captureFile), CAPTURE_GRANT);
            CaptureProvider.removeFile(captureFile);
            captureFile = null;
        }
    }

    private void finishCapture(long ticket, int resultCode) {
        if (resultCode != RESULT_OK || captureFile == null || captureFile.length() == 0) {
            discardCapture();
            finishPicker(ticket, resultCode == RESULT_OK ? "相机没有返回照片。" : null);
            return;
        }
        File captured = captureFile;
        captureFile = null;
        Uri uri = CaptureProvider.uri(this, captured);
        revokeUriPermission(uri, CAPTURE_GRANT);
        documents.execute(() -> {
            try {
                openDocuments(Collections.singletonList(uri), false, "无法读取拍摄的照片。",
                        (descriptors, names, error) -> publishPicker(ticket, descriptors, names, error));
            } finally {
                CaptureProvider.removeFile(captured);
            }
        });
    }

    public void requestDocument(long ticket, String outputName, int maximum) {
        runOnUiThread(() -> launchPicker(ticket, outputName, maximum));
    }

    private void launchPicker(long ticket, String outputName, int maximum) {
        if (isFinishing() || isDestroyed() || pickerTicket != 0) {
            documentResult(ticket, null, null, "文件选择器暂不可用。");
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
            intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, maximum > 1);
        }
        pickerTicket = ticket;
        pickerRequest = writing ? CREATE_DOCUMENT : OPEN_DOCUMENT;
        pickerLimit = maximum;
        try {
            startActivityForResult(intent, pickerRequest);
        } catch (ActivityNotFoundException | SecurityException error) {
            finishPicker(ticket, "无法打开系统文件选择器。");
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
        if (requestCode == CAPTURE_PHOTO) {
            finishCapture(ticket, resultCode);
            return;
        }
        if (resultCode != RESULT_OK || data == null) {
            finishPicker(ticket, null);
            return;
        }
        List<Uri> uris;
        try {
            uris = documentUris(data.getClipData(), data.getData(), pickerLimit);
        } catch (IllegalArgumentException error) {
            finishPicker(ticket, error.getMessage());
            return;
        }
        boolean writing = requestCode == CREATE_DOCUMENT;
        String failure = writing ? "无法写入所选位置。" : "无法读取所选文件。";
        documents.execute(() -> openDocuments(uris, writing, failure,
                (descriptors, names, error) -> publishPicker(ticket, descriptors, names, error)));
    }

    private void publishPicker(long ticket, int[] descriptors, String[] names, String error) {
        runOnUiThread(() -> clearPicker(ticket));
        // Native code duplicates each descriptor before this callback returns.
        documentResult(ticket, descriptors, names, error);
    }

    private interface DocumentCallback {
        void finish(int[] descriptors, String[] names, String error);
    }

    private void openDocuments(List<Uri> uris, boolean writing, String failure, DocumentCallback callback) {
        ParcelFileDescriptor[] files = new ParcelFileDescriptor[uris.size()];
        int[] descriptors = new int[files.length];
        String[] names = new String[files.length];
        String error = null;
        try {
            for (int index = 0; index < files.length; index++) {
                Uri uri = uris.get(index);
                files[index] = getContentResolver().openFileDescriptor(uri, writing ? "wt" : "r");
                if (files[index] == null) {
                    throw new IOException("Document provider declined the request");
                }
                descriptors[index] = files[index].getFd();
                names[index] = writing ? "" : displayName(uri);
            }
        } catch (IOException | RuntimeException denied) {
            error = failure;
        }
        try {
            callback.finish(error == null ? descriptors : null, error == null ? names : null, error);
        } finally {
            for (ParcelFileDescriptor file : files) {
                if (file != null) {
                    try {
                        file.close();
                    } catch (IOException ignored) {
                        Log.w("Crafting Table", "Could not close a document descriptor");
                    }
                }
            }
        }
    }

    private boolean clearPicker(long ticket) {
        if (pickerTicket != ticket) {
            return false;
        }
        pickerTicket = 0;
        pickerRequest = 0;
        return true;
    }

    private void finishPicker(long ticket, String error) {
        if (clearPicker(ticket)) {
            documentResult(ticket, null, null, error);
        }
    }

    @Override
    protected void onDestroy() {
        if (pickerTicket != 0) {
            finishPicker(pickerTicket, null);
        }
        discardCapture();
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
