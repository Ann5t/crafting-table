package dev.craftingtable.desk;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;

/** Checks the self-hosted center for assistant messages while the app is in the background. */
public final class AssistantNotificationJob extends JobService {
    static final String OPEN_ASSISTANT = "dev.craftingtable.desk.OPEN_ASSISTANT";
    private static final String CHANNEL = "assistant_updates";
    private static final int JOB = 6386;
    private static final int NOTIFICATION = 6387;
    private static final int RESPONSE_LIMIT = 4096;
    static volatile boolean foreground;

    private final ExecutorService executor = Executors.newSingleThreadExecutor();
    private Future<?> request;
    private volatile long generation;

    private static class Connection {
        final URL endpoint;
        final String token;

        Connection(URL endpoint, String token) {
            this.endpoint = endpoint;
            this.token = token;
        }
    }

    private static Connection readConnection(Context context) {
        byte[] raw = null;
        try {
            raw = LocalRecords.load(context, "connection");
            if (raw == null) {
                return null;
            }
            JSONObject settings = new JSONObject(new String(raw, StandardCharsets.UTF_8));
            URI origin = new URI(settings.getString("url"));
            String token = settings.getString("token");
            if (!"https".equalsIgnoreCase(origin.getScheme()) || origin.getHost() == null
                    || origin.getRawUserInfo() != null || origin.getRawQuery() != null
                    || origin.getRawFragment() != null || token.isEmpty() || token.length() > 256
                    || token.chars().anyMatch(ch -> ch < 33 || ch > 126)) {
                return null;
            }
            String base = origin.toASCIIString().replaceFirst("/+$", "");
            return new Connection(new URL(base + "/api/assistant/notification"), token);
        } catch (Exception invalidSettings) {
            return null;
        } finally {
            if (raw != null) {
                Arrays.fill(raw, (byte) 0);
            }
        }
    }

    private static NotificationManager manager(Context context) {
        return context.getSystemService(NotificationManager.class);
    }

    private static boolean enabled(Context context) {
        NotificationManager manager = manager(context);
        if (manager == null || !manager.areNotificationsEnabled()) {
            return false;
        }
        manager.createNotificationChannel(new NotificationChannel(CHANNEL, "助手进展",
                NotificationManager.IMPORTANCE_DEFAULT));
        NotificationChannel channel = manager.getNotificationChannel(CHANNEL);
        return channel != null && channel.getImportance() != NotificationManager.IMPORTANCE_NONE;
    }

    static void updateSchedule(Context context) {
        try {
            schedule(context);
        } catch (IllegalArgumentException | IllegalStateException | SecurityException unavailable) {
            // Android job restrictions must not interrupt saving connection settings.
        }
    }

    private static void schedule(Context context) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);
        if (scheduler == null) {
            return;
        }
        if (readConnection(context) == null || !enabled(context)) {
            scheduler.cancel(JOB);
            NotificationManager manager = manager(context);
            if (manager != null) {
                manager.cancel(NOTIFICATION);
            }
            return;
        }
        if (scheduler.getPendingJob(JOB) == null) {
            scheduler.schedule(new JobInfo.Builder(JOB,
                    new ComponentName(context, AssistantNotificationJob.class))
                    .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                    .setPeriodic(15L * 60 * 1000)
                    .setPersisted(true)
                    .build());
        }
    }

    static synchronized void show(Context context, String update) {
        try {
            if (!UUID.fromString(update).toString().equals(update) || !enabled(context)) {
                return;
            }
        } catch (IllegalArgumentException invalidUpdate) {
            return;
        }
        SharedPreferences inbox = context.getSharedPreferences("assistant_notifications", Context.MODE_PRIVATE);
        if (update.equals(inbox.getString("last_alert", ""))) {
            return;
        }
        Intent intent = new Intent(context, CraftingTableActivity.class).setAction(OPEN_ASSISTANT)
                .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent open = PendingIntent.getActivity(context, 0, intent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Notification alert = new Notification.Builder(context, CHANNEL)
                .setSmallIcon(android.R.drawable.ic_dialog_info)
                .setContentTitle(context.getApplicationInfo().loadLabel(context.getPackageManager()) + "助手")
                .setContentText("有一条新进展")
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                .setOnlyAlertOnce(true)
                .setAutoCancel(true)
                .setContentIntent(open)
                .build();
        try {
            manager(context).notify(NOTIFICATION, alert);
        } catch (SecurityException permissionRevoked) {
            return;
        }
        inbox.edit().putString("last_alert", update).apply();
    }

    private static void check(Context context) {
        Connection settings = readConnection(context);
        if (settings == null || foreground || !enabled(context)) {
            return;
        }
        HttpURLConnection request = null;
        try {
            request = (HttpURLConnection) settings.endpoint.openConnection();
            request.setInstanceFollowRedirects(false);
            request.setUseCaches(false);
            request.setConnectTimeout(6500);
            request.setReadTimeout(6500);
            request.setRequestProperty("Authorization", "Bearer " + settings.token);
            if (request.getResponseCode() != 200) {
                return;
            }
            try (InputStream body = request.getInputStream();
                 ByteArrayOutputStream bytes = new ByteArrayOutputStream()) {
                byte[] buffer = new byte[512];
                int length;
                while ((length = body.read(buffer)) != -1) {
                    if (bytes.size() + length > RESPONSE_LIMIT) {
                        return;
                    }
                    bytes.write(buffer, 0, length);
                }
                if (!Thread.currentThread().isInterrupted() && !foreground) {
                    JSONObject message = new JSONObject(bytes.toString("UTF-8"));
                    if (message.isNull("unread")) {
                        manager(context).cancel(NOTIFICATION);
                    } else {
                        show(context, message.getString("unread"));
                    }
                }
            }
        } catch (Exception offline) {
            // This periodic check has no foreground error UI.
        } finally {
            if (request != null) {
                request.disconnect();
            }
        }
    }

    @Override
    public boolean onStartJob(JobParameters params) {
        long expected = ++generation;
        request = executor.submit(() -> {
            check(this);
            if (generation == expected) {
                jobFinished(params, false);
            }
        });
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters params) {
        generation++;
        if (request != null) {
            request.cancel(true);
        }
        return false;
    }

    @Override
    public void onDestroy() {
        generation++;
        executor.shutdownNow();
        super.onDestroy();
    }
}
