package dev.craftingtable.desk;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.net.Uri;
import android.view.ViewGroup;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Toast;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.Set;

final class Browser {
    private Browser() {}

    static boolean open(Activity activity, String address, boolean previewAllowed) {
        Uri url = Uri.parse(address).normalizeScheme();
        if (!isWebPage(url)) {
            return false;
        }
        if (previewAllowed && "https".equals(url.getScheme())) {
            // Android compatibility layers can advertise a browser and still
            // intercept the intent to open an app store.
            activity.runOnUiThread(() -> preview(activity, url));
            return true;
        }
        Intent view = viewPage(url);
        return openInstalledBrowser(activity, url, view) || (!previewAllowed && launch(activity, view));
    }

    private static boolean isWebPage(Uri url) {
        return ("https".equals(url.getScheme()) || "http".equals(url.getScheme()))
                && url.getHost() != null && !url.getHost().isEmpty() && url.getUserInfo() == null;
    }

    private static Intent viewPage(Uri url) {
        return new Intent(Intent.ACTION_VIEW, url).addCategory(Intent.CATEGORY_BROWSABLE);
    }

    private static boolean openInstalledBrowser(Activity activity, Uri url, Intent view) {
        PackageManager packages = activity.getPackageManager();
        Intent browser = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_APP_BROWSER);
        Set<String> browserPackages = new HashSet<>();
        for (ResolveInfo option : packages.queryIntentActivities(browser, 0)) {
            if (option.activityInfo != null) {
                browserPackages.add(option.activityInfo.packageName);
            }
        }
        if (browserPackages.isEmpty()) {
            return false;
        }

        // Use an unrelated host to avoid selecting the target site's own app.
        Intent probe = viewPage(Uri.parse(url.getScheme() + "://browser-selection.invalid/"));
        ResolveInfo preferred = packages.resolveActivity(probe, PackageManager.MATCH_DEFAULT_ONLY);
        ArrayList<Intent> candidates = new ArrayList<>();
        for (ResolveInfo option : packages.queryIntentActivities(probe, PackageManager.MATCH_DEFAULT_ONLY)) {
            if (option.activityInfo == null || !browserPackages.remove(option.activityInfo.packageName)) {
                continue;
            }
            String name = option.activityInfo.packageName;
            Intent target = new Intent(view).setPackage(name);
            if (preferred != null && preferred.activityInfo != null
                    && name.equals(preferred.activityInfo.packageName)) {
                if (launch(activity, target)) {
                    return true;
                }
            } else {
                candidates.add(target);
            }
        }
        if (candidates.isEmpty()) {
            return false;
        }
        Intent first = candidates.remove(0);
        if (candidates.isEmpty()) {
            return launch(activity, first);
        }
        Intent chooser = Intent.createChooser(first, "选择浏览器");
        chooser.putExtra(Intent.EXTRA_INITIAL_INTENTS, candidates.toArray(new Intent[0]));
        return launch(activity, chooser);
    }

    private static boolean launch(Activity activity, Intent intent) {
        try {
            activity.startActivity(intent);
            return true;
        } catch (ActivityNotFoundException | SecurityException error) {
            return false;
        }
    }

    private static void preview(Activity activity, Uri url) {
        if (activity.isFinishing() || activity.isDestroyed()) {
            return;
        }
        final WebView page;
        try {
            page = new WebView(activity);
        } catch (RuntimeException unavailable) {
            Toast.makeText(activity, "此设备没有可用的浏览器。", Toast.LENGTH_LONG).show();
            return;
        }
        page.getSettings().setJavaScriptEnabled(true);
        page.getSettings().setDomStorageEnabled(true);
        page.getSettings().setAllowFileAccess(false);
        page.getSettings().setAllowContentAccess(false);
        page.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                return !isWebPage(request.getUrl());
            }
        });
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle(url.getHost())
                .setView(page)
                .setPositiveButton("关闭", null)
                .create();
        dialog.setOnDismissListener(ignored -> {
            page.stopLoading();
            if (page.getParent() instanceof ViewGroup) {
                ((ViewGroup) page.getParent()).removeView(page);
            }
            page.destroy();
        });
        dialog.show();
        dialog.getWindow().setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
        page.loadUrl(url.toString());
    }
}
