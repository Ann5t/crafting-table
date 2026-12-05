package dev.nexus.app;

import android.annotation.SuppressLint;
import android.content.Context;
import android.content.SharedPreferences;
import android.os.Bundle;
import android.text.InputType;
import android.view.ViewGroup;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import androidx.appcompat.app.AlertDialog;
import androidx.appcompat.app.AppCompatActivity;

/**
 * Nexus 手机端：本质是一个"指着某个 hub 的浏览器"。
 *
 * 不内嵌任何 agent 逻辑——手机只负责看和指挥。
 * 首次启动让你填 hub 地址和 token，之后长按页面可以改。
 */
public class MainActivity extends AppCompatActivity {

    private WebView web;
    private SharedPreferences prefs;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        prefs = getSharedPreferences("nexus", Context.MODE_PRIVATE);
        setContentView(buildUi());

        if (prefs.getString("url", "").isEmpty()) {
            showSetup();
        } else {
            loadHub();
        }
    }

    private LinearLayout buildUi() {
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setLayoutParams(new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        web = new WebView(this);
        web.setLayoutParams(new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setLoadWithOverviewMode(true);
        s.setUseWideViewPort(true);
        web.setWebViewClient(new WebViewClient());
        web.setBackgroundColor(0xFF0A0B0D);

        web.setOnLongClickListener(v -> {
            showSetup();
            return true;
        });

        root.addView(web, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));

        TextView hint = new TextView(this);
        hint.setText("长按页面可以改 hub 地址");
        hint.setTextSize(10);
        hint.setTextColor(0xFF79818C);
        hint.setPadding(24, 8, 24, 8);
        root.addView(hint);
        return root;
    }

    private void loadHub() {
        String url = prefs.getString("url", "").trim();
        String token = prefs.getString("token", "").trim();
        if (!url.startsWith("http")) url = "http://" + url;
        if (!url.contains("://")) url = "http://" + url;
        String full = token.isEmpty() ? url : url + (url.contains("?") ? "&" : "?") + "token=" + token;
        web.loadUrl(full);
    }

    @SuppressLint("SetTextI18n")
    private void showSetup() {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = (int) (16 * getResources().getDisplayMetrics().density);
        box.setPadding(pad, pad / 2, pad, 0);

        final EditText urlInput = new EditText(this);
        urlInput.setHint("http://1.2.3.4:8080");
        urlInput.setText(prefs.getString("url", ""));
        urlInput.setInputType(InputType.TYPE_TEXT_VARIATION_URI);
        box.addView(urlInput);

        final EditText tokenInput = new EditText(this);
        tokenInput.setHint("token（启动日志里那串）");
        tokenInput.setText(prefs.getString("token", ""));
        tokenInput.setInputType(InputType.TYPE_CLASS_TEXT);
        box.addView(tokenInput);

        new AlertDialog.Builder(this)
                .setTitle("连接 Nexus hub")
                .setView(box)
                .setPositiveButton("连接", (d, w) -> {
                    String url = urlInput.getText().toString().trim();
                    if (url.isEmpty()) {
                        Toast.makeText(this, "地址不能为空", Toast.LENGTH_SHORT).show();
                        return;
                    }
                    if (!url.startsWith("http")) url = "http://" + url;
                    prefs.edit()
                            .putString("url", url)
                            .putString("token", tokenInput.getText().toString().trim())
                            .apply();
                    loadHub();
                })
                .setNegativeButton("取消", null)
                .show();
    }

    @Override
    public void onBackPressed() {
        if (web != null && web.canGoBack()) {
            web.goBack();
        } else {
            super.onBackPressed();
        }
    }
}
