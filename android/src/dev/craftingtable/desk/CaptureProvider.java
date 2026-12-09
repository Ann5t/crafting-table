package dev.craftingtable.desk;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.util.Log;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/** Exposes a single granted, app-private temporary JPEG to the system camera. */
public final class CaptureProvider extends ContentProvider {
    private static final long STALE_CAPTURE_MS = 24 * 60 * 60 * 1000L;

    private static File directory(Context context) {
        return new File(context.getCacheDir(), "camera-captures");
    }

    static File createFile(Context context) throws IOException {
        File folder = directory(context);
        if (!folder.mkdirs() && !folder.isDirectory()) {
            throw new IOException("Could not create camera cache");
        }
        File[] previous = folder.listFiles();
        if (previous != null) {
            long oldest = System.currentTimeMillis() - STALE_CAPTURE_MS;
            for (File file : previous) {
                if (file.isFile() && file.lastModified() < oldest) {
                    removeFile(file);
                }
            }
        }
        return File.createTempFile("photo-", ".jpg", folder);
    }

    static void removeFile(File file) {
        if (!file.delete() && file.exists()) {
            Log.w("Crafting Table", "Could not remove temporary camera capture");
        }
    }

    static Uri uri(Context context, File file) {
        return new Uri.Builder().scheme("content").authority(context.getPackageName() + ".capture")
                .appendPath(file.getName()).build();
    }

    private File capture(Uri uri) throws FileNotFoundException {
        String name = uri.getLastPathSegment();
        if (uri.getPathSegments().size() != 1 || name == null || !name.matches("photo-[A-Za-z0-9_-]+[.]jpg")) {
            throw new FileNotFoundException("Invalid camera capture URI");
        }
        File file = new File(directory(getContext()), name);
        if (!file.isFile()) {
            throw new FileNotFoundException("Camera capture no longer exists");
        }
        return file;
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public String getType(Uri uri) {
        return "image/jpeg";
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        return ParcelFileDescriptor.open(capture(uri), ParcelFileDescriptor.parseMode(mode));
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection, String[] args, String sortOrder) {
        String[] columns = projection == null ? new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE}
                : projection;
        MatrixCursor cursor = new MatrixCursor(columns, 1);
        File file;
        try {
            file = capture(uri);
        } catch (FileNotFoundException missing) {
            return cursor;
        }
        Object[] values = new Object[columns.length];
        for (int index = 0; index < columns.length; index++) {
            if (OpenableColumns.DISPLAY_NAME.equals(columns[index])) {
                String stamp = new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).format(new Date(file.lastModified()));
                values[index] = "拍照-" + stamp + ".jpg";
            } else if (OpenableColumns.SIZE.equals(columns[index])) {
                values[index] = file.length();
            }
        }
        cursor.addRow(values);
        return cursor;
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri uri, String selection, String[] args) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri uri, ContentValues values, String selection, String[] args) {
        throw new UnsupportedOperationException();
    }
}
