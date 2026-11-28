package com.phonedeck.remote;

import android.Manifest;
import android.annotation.SuppressLint;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import androidx.activity.OnBackPressedCallback;
import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.appcompat.app.AppCompatActivity;
import androidx.core.content.ContextCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.journeyapps.barcodescanner.ScanContract;
import com.journeyapps.barcodescanner.ScanOptions;

import org.json.JSONObject;

public class MainActivity extends AppCompatActivity {

    private static final String START_URL = "file:///android_asset/www/index.html";
    private static final String LINK_SCHEME = "phonedeck";
    private static final int BG_COLOR = 0xFF0B0D10;

    private WebView webView;
    private volatile boolean pageLoaded = false;

    private final Object linkLock = new Object();
    private String pendingLink = null;

    private final ActivityResultLauncher<ScanOptions> scanLauncher =
            registerForActivityResult(new ScanContract(), result -> deliverScan(result.getContents()));

    private final ActivityResultLauncher<String> cameraPermissionLauncher =
            registerForActivityResult(new ActivityResultContracts.RequestPermission(), granted -> {
                if (Boolean.TRUE.equals(granted)) {
                    launchScanner();
                } else {
                    deliverScan(null);
                }
            });

    @SuppressLint({"SetJavaScriptEnabled", "AddJavascriptInterface"})
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        webView = new WebView(this);
        webView.setBackgroundColor(BG_COLOR);
        webView.setOverScrollMode(View.OVER_SCROLL_NEVER);
        webView.setOnLongClickListener(v -> true);
        webView.setLongClickable(false);
        webView.setHapticFeedbackEnabled(false);
        setContentView(webView);

        setupSystemBars();

        WebSettings s = webView.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setAllowFileAccess(true);
        s.setAllowUniversalAccessFromFileURLs(true);
        s.setAllowFileAccessFromFileURLs(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        s.setTextZoom(100);
        s.setSupportZoom(false);
        s.setBuiltInZoomControls(false);
        s.setDisplayZoomControls(false);

        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG);

        webView.setWebChromeClient(new WebChromeClient());
        webView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri uri = request.getUrl();
                String scheme = uri.getScheme();
                if ("file".equalsIgnoreCase(scheme)) {
                    return false;
                }
                if (LINK_SCHEME.equalsIgnoreCase(scheme)) {
                    sendLinkToPage(uri.toString());
                    return true;
                }
                openExternalUrl(uri.toString());
                return true;
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                pageLoaded = true;
            }
        });

        webView.addJavascriptInterface(new NativeBridge(), "PhoneDeckNative");

        getOnBackPressedDispatcher().addCallback(this, new OnBackPressedCallback(true) {
            @Override
            public void handleOnBackPressed() {
                onBackFromSystem();
            }
        });

        // Cold start: keep the deep link for takePendingLink(). Skip it when the activity is
        // recreated or relaunched from recents, otherwise the same link would be replayed.
        if (savedInstanceState == null) {
            Intent intent = getIntent();
            if (intent != null && (intent.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) {
                String link = extractLink(intent);
                if (link != null) {
                    synchronized (linkLock) {
                        pendingLink = link;
                    }
                }
            }
        }

        webView.loadUrl(START_URL);
    }

    private void setupSystemBars() {
        Window w = getWindow();
        w.setStatusBarColor(BG_COLOR);
        w.setNavigationBarColor(BG_COLOR);
        WindowInsetsControllerCompat ic = WindowCompat.getInsetsController(w, w.getDecorView());
        ic.setAppearanceLightStatusBars(false);
        ic.setAppearanceLightNavigationBars(false);
    }

    @Override
    public void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        String link = extractLink(intent);
        if (link != null) {
            sendLinkToPage(link);
        }
    }

    @Override
    protected void onDestroy() {
        if (webView != null) {
            webView.removeJavascriptInterface("PhoneDeckNative");
            webView.destroy();
            webView = null;
        }
        super.onDestroy();
    }

    // ---------------------------------------------------------------- helpers

    private static String extractLink(Intent intent) {
        if (intent == null) return null;
        Uri data = intent.getData();
        if (data == null || !LINK_SCHEME.equalsIgnoreCase(data.getScheme())) return null;
        return data.toString();
    }

    /** Running app: hand the link to the page; page not ready yet: keep it for takePendingLink(). */
    private void sendLinkToPage(String link) {
        if (pageLoaded) {
            callJs("window.PhoneDeckApp && window.PhoneDeckApp.onLink(" + jsString(link) + ")");
        } else {
            synchronized (linkLock) {
                pendingLink = link;
            }
        }
    }

    private void onBackFromSystem() {
        if (webView == null || !pageLoaded) {
            moveTaskToBack(true);
            return;
        }
        String js = "(function(){try{return !!(window.PhoneDeckApp && window.PhoneDeckApp.onBack"
                + " ? window.PhoneDeckApp.onBack() : false);}catch(e){return false;}})()";
        webView.evaluateJavascript(js, value -> {
            if (!"true".equals(value)) {
                // keep the process (and the server connection) warm instead of finishing
                moveTaskToBack(true);
            }
        });
    }

    /** Runs JS on the UI thread. */
    private void callJs(String js) {
        runOnUiThread(() -> {
            if (webView != null) {
                webView.evaluateJavascript(js, null);
            }
        });
    }

    /** JSON/JS string literal (or "null"). */
    private static String jsString(String s) {
        if (s == null) return "null";
        return JSONObject.quote(s).replace("\u2028", "\\u2028").replace("\u2029", "\\u2029");
    }

    private void deliverScan(String text) {
        callJs("window.PhoneDeckApp && window.PhoneDeckApp.onScan(" + jsString(text) + ")");
    }

    private void startScan() {
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA)
                == PackageManager.PERMISSION_GRANTED) {
            launchScanner();
        } else {
            cameraPermissionLauncher.launch(Manifest.permission.CAMERA);
        }
    }

    private void launchScanner() {
        ScanOptions options = new ScanOptions();
        options.setDesiredBarcodeFormats(ScanOptions.QR_CODE);
        options.setPrompt(getString(R.string.scan_prompt));
        options.setBeepEnabled(false);
        options.setBarcodeImageEnabled(false);
        options.setOrientationLocked(true);
        try {
            scanLauncher.launch(options);
        } catch (ActivityNotFoundException e) {
            deliverScan(null);
        }
    }

    private void doHaptic(String kind) {
        int constant;
        if ("heavy".equals(kind)) {
            constant = HapticFeedbackConstants.LONG_PRESS;
        } else if ("error".equals(kind)) {
            constant = Build.VERSION.SDK_INT >= 30
                    ? HapticFeedbackConstants.REJECT
                    : HapticFeedbackConstants.LONG_PRESS;
        } else {
            constant = HapticFeedbackConstants.VIRTUAL_KEY;
        }
        boolean done = webView != null
                && webView.performHapticFeedback(constant, HapticFeedbackConstants.FLAG_IGNORE_VIEW_SETTING);
        if (!done) {
            vibrateFallback(kind);
        }
    }

    @SuppressWarnings("deprecation")
    private void vibrateFallback(String kind) {
        Vibrator v = (Vibrator) getSystemService(Context.VIBRATOR_SERVICE);
        if (v == null || !v.hasVibrator()) return;
        long ms = "heavy".equals(kind) ? 40 : ("error".equals(kind) ? 80 : 15);
        try {
            v.vibrate(VibrationEffect.createOneShot(ms, VibrationEffect.DEFAULT_AMPLITUDE));
        } catch (RuntimeException ignored) {
            // some OEM builds throw without a vibrator service; haptics are best effort
        }
    }

    private void setKeepScreenOn(boolean on) {
        if (on) {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        } else {
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        }
    }

    private void openExternalUrl(String url) {
        if (url == null || url.isEmpty()) return;
        try {
            Intent i = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(i);
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // nothing can open it
        }
    }

    // ---------------------------------------------------------------- JS bridge

    /** Exposed to the page as window.PhoneDeckNative. Called on a WebView background thread. */
    public final class NativeBridge {

        @JavascriptInterface
        public void haptic(String kind) {
            runOnUiThread(() -> doHaptic(kind));
        }

        @JavascriptInterface
        public void keepScreenOn(boolean on) {
            runOnUiThread(() -> setKeepScreenOn(on));
        }

        @JavascriptInterface
        public void scanQr() {
            runOnUiThread(MainActivity.this::startScan);
        }

        @JavascriptInterface
        public String takePendingLink() {
            synchronized (linkLock) {
                String link = pendingLink;
                pendingLink = null;
                return link == null ? "" : link;
            }
        }

        @JavascriptInterface
        public String appVersion() {
            return BuildConfig.VERSION_NAME;
        }

        @JavascriptInterface
        public void openExternal(String url) {
            runOnUiThread(() -> openExternalUrl(url));
        }
    }
}
