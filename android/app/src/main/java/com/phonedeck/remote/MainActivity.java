package com.phonedeck.remote;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.provider.Settings;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.view.Window;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import androidx.activity.OnBackPressedCallback;
import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.appcompat.app.AppCompatActivity;
import androidx.core.content.ContextCompat;
import androidx.core.content.FileProvider;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.journeyapps.barcodescanner.ScanContract;
import com.journeyapps.barcodescanner.ScanOptions;

import org.json.JSONObject;

import java.io.File;
import java.util.Locale;
import java.util.regex.Pattern;

public class MainActivity extends AppCompatActivity {

    private static final String START_URL = "file:///android_asset/www/index.html";
    private static final String LINK_SCHEME = "phonedeck";
    private static final int BG_COLOR = 0xFF000000;
    private static final String UPDATE_URL_PREFIX =
            "https://github.com/qutlawsoasis-debug/PhoneDeck/releases/download/";
    private static final String UPDATE_FILE_NAME = "PhoneDeck-update.apk";
    private static final String APK_MIME = "application/vnd.android.package-archive";
    private static final String ASSET_PREFIX = "file:///android_asset/";
    private static final Pattern HOME_QUERY = Pattern.compile("^\\?[A-Za-z0-9=&%._~:/+-]{0,2000}$");

    private WebView webView;
    private volatile boolean pageLoaded = false;

    private final Object linkLock = new Object();
    private String pendingLink = null;

    // ---- self-update state (UI thread only) ----
    private long updateDownloadId = -1;
    private BroadcastReceiver downloadReceiver = null;
    private final Handler progressHandler = new Handler(Looper.getMainLooper());
    private Runnable progressPoller = null;
    private ConnectivityManager.NetworkCallback networkCallback = null;
    private boolean resumed = false;
    /** Install is waiting for onResume (permission screen, or the app was in the background). */
    private boolean pendingInstall = false;
    /** The user was already sent to the "install unknown apps" screen for this update. */
    private boolean askedInstallPermission = false;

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

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        setupSystemBars();
        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG);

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

        createWebView();
        registerNetworkWatcher();
    }

    private void registerNetworkWatcher() {
        ConnectivityManager cm = (ConnectivityManager) getSystemService(Context.CONNECTIVITY_SERVICE);
        if (cm == null) return;
        networkCallback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network network) {
                if (resumed && pageLoaded) {
                    callJs("window.PhoneDeckApp && window.PhoneDeckApp.onNetworkRestore && window.PhoneDeckApp.onNetworkRestore()");
                }
            }
        };
        try {
            cm.registerDefaultNetworkCallback(networkCallback);
        } catch (RuntimeException ignored) {
            networkCallback = null;
        }
    }

    /** Creates and configures the WebView, puts it on screen and loads the page. */
    @SuppressLint({"SetJavaScriptEnabled", "AddJavascriptInterface"})
    private void createWebView() {
        pageLoaded = false;

        WebView wv = new WebView(this);
        wv.setBackgroundColor(BG_COLOR);
        wv.setOverScrollMode(View.OVER_SCROLL_NEVER);
        wv.setOnLongClickListener(v -> true);
        wv.setLongClickable(false);
        wv.setHapticFeedbackEnabled(false);

        WebSettings s = wv.getSettings();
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
        s.setCacheMode(WebSettings.LOAD_DEFAULT);

        wv.setWebChromeClient(new WebChromeClient());
        wv.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri uri = request.getUrl();
                String scheme = uri.getScheme();
                if (isAllowedInWebView(uri)) {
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
            public void onPageStarted(WebView view, String url, Bitmap favicon) {
                if (view == webView) {
                    pageLoaded = false;
                }
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                // Readiness is signalled by the page itself via PhoneDeckNative.ready().
            }

            @Override
            public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
                if (view != webView || request == null || !request.isForMainFrame()) return;
                Uri u = request.getUrl();
                String sc = u == null ? null : u.getScheme();
                if ("http".equalsIgnoreCase(sc) || "https".equalsIgnoreCase(sc)) {
                    view.loadUrl(START_URL + "?offline=1");
                }
            }

            @Override
            public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
                recoverFromRenderProcessGone(view);
                return true;
            }
        });

        wv.addJavascriptInterface(new NativeBridge(), "PhoneDeckNative");

        webView = wv;
        setContentView(wv);
        wv.loadUrl(START_URL);
    }

    /** The renderer crashed or was killed: drop the dead WebView and start over with a fresh one. */
    private void recoverFromRenderProcessGone(WebView dead) {
        boolean current = dead == webView;
        ViewParent parent = dead.getParent();
        if (parent instanceof ViewGroup) {
            ((ViewGroup) parent).removeView(dead);
        }
        dead.destroy();
        if (current) {
            webView = null;
            pageLoaded = false;
            if (!isFinishing() && !isDestroyed()) {
                createWebView();
            }
        }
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
    protected void onPause() {
        super.onPause();
        resumed = false;
        if (webView != null) {
            webView.onPause();
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        resumed = true;
        if (webView != null) {
            webView.onResume();
        }
        if (pendingInstall) {
            pendingInstall = false;
            if (askedInstallPermission && !canInstallPackages()) {
                askedInstallPermission = false;
                reportUpdateError("Нет разрешения на установку приложений");
            } else {
                tryInstallUpdate();
            }
        }
    }

    @Override
    protected void onDestroy() {
        if (networkCallback != null) {
            ConnectivityManager cm = (ConnectivityManager) getSystemService(Context.CONNECTIVITY_SERVICE);
            if (cm != null) {
                try {
                    cm.unregisterNetworkCallback(networkCallback);
                } catch (IllegalArgumentException ignored) {
                }
            }
            networkCallback = null;
        }
        if (downloadReceiver != null) {
            try {
                unregisterReceiver(downloadReceiver);
            } catch (IllegalArgumentException ignored) {
                // already unregistered
            }
            downloadReceiver = null;
        }
        stopProgressPoll();
        if (webView != null) {
            WebView wv = webView;
            webView = null;
            pageLoaded = false;
            wv.removeJavascriptInterface("PhoneDeckNative");
            ViewParent parent = wv.getParent();
            if (parent instanceof ViewGroup) {
                ((ViewGroup) parent).removeView(wv);
            }
            wv.destroy();
        }
        super.onDestroy();
    }

    // ---------------------------------------------------------------- helpers

    /** In-WebView navigation is allowed only for bundled assets and http pages on LAN hosts. */
    private static boolean isAllowedInWebView(Uri uri) {
        if (uri == null) return false;
        String scheme = uri.getScheme();
        if ("file".equalsIgnoreCase(scheme)) {
            String path = uri.getPath();
            return uri.toString().startsWith(ASSET_PREFIX)
                    && path != null
                    && path.startsWith("/android_asset/")
                    && !path.contains("..");
        }
        if ("http".equalsIgnoreCase(scheme)) {
            return isLanHost(uri.getHost());
        }
        return false;
    }

    private static boolean isLanHost(String host) {
        if (host == null || host.isEmpty()) return false;
        String h = host.toLowerCase(Locale.ROOT);
        if (h.endsWith(".local")) {
            return h.length() > ".local".length() && h.matches("^[a-z0-9.-]+$");
        }
        int[] ip = parseIpv4(h);
        if (ip == null) return false;
        int a = ip[0];
        int b = ip[1];
        return a == 10
                || a == 127
                || (a == 172 && b >= 16 && b <= 31)
                || (a == 192 && b == 168)
                || (a == 169 && b == 254);
    }

    /** Strict dotted-quad parser: exactly 4 decimal parts, each 0..255. Returns null otherwise. */
    private static int[] parseIpv4(String s) {
        String[] parts = s.split("\\.", -1);
        if (parts.length != 4) return null;
        int[] out = new int[4];
        for (int i = 0; i < 4; i++) {
            String p = parts[i];
            if (p.isEmpty() || p.length() > 3) return null;
            for (int j = 0; j < p.length(); j++) {
                char c = p.charAt(j);
                if (c < '0' || c > '9') return null;
            }
            int v = Integer.parseInt(p);
            if (v > 255) return null;
            out[i] = v;
        }
        return out;
    }

    private static String extractLink(Intent intent) {
        if (intent == null) return null;
        Uri data = intent.getData();
        if (data == null || !LINK_SCHEME.equalsIgnoreCase(data.getScheme())) return null;
        return data.toString();
    }

    /**
     * Page ready (it called PhoneDeckNative.ready()): hand the link over now.
     * Otherwise keep it: the page takes it via takePendingLink(), or ready() delivers it.
     */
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

    // ---------------------------------------------------------------- self-update

    private static boolean isAllowedUpdateUrl(String url) {
        return url != null
                && url.startsWith(UPDATE_URL_PREFIX)
                && url.endsWith(".apk")
                && url.length() > UPDATE_URL_PREFIX.length() + 4
                && !url.contains("..")
                && !url.contains("?")
                && !url.contains("#")
                && !url.contains("\\")
                && url.indexOf(' ') < 0;
    }

    private File updateFile() {
        File dir = getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS);
        return dir == null ? null : new File(dir, UPDATE_FILE_NAME);
    }

    private void reportUpdateError(String msg) {
        stopProgressPoll();
        callJs("window.PhoneDeckApp && window.PhoneDeckApp.onUpdateError && window.PhoneDeckApp.onUpdateError("
                + jsString(msg) + ")");
    }

    private void reportUpdateProgress(String state, int pct) {
        callJs("window.PhoneDeckApp && window.PhoneDeckApp.onUpdateProgress && window.PhoneDeckApp.onUpdateProgress("
                + jsString(state) + "," + pct + ")");
    }

    private void stopProgressPoll() {
        if (progressPoller != null) {
            progressHandler.removeCallbacks(progressPoller);
            progressPoller = null;
        }
    }

    private void startProgressPoll(long id) {
        stopProgressPoll();
        progressPoller = new Runnable() {
            @Override
            public void run() {
                if (updateDownloadId != id) return;
                DownloadManager dm = (DownloadManager) getSystemService(Context.DOWNLOAD_SERVICE);
                if (dm == null) return;
                Cursor c = null;
                try {
                    c = dm.query(new DownloadManager.Query().setFilterById(id));
                    if (c != null && c.moveToFirst()) {
                        int si = c.getColumnIndex(DownloadManager.COLUMN_STATUS);
                        int st = si >= 0 ? c.getInt(si) : -1;
                        if (st == DownloadManager.STATUS_RUNNING || st == DownloadManager.STATUS_PAUSED) {
                            int di = c.getColumnIndex(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR);
                            int ti = c.getColumnIndex(DownloadManager.COLUMN_TOTAL_SIZE_BYTES);
                            long dl = di >= 0 ? c.getLong(di) : 0;
                            long tot = ti >= 0 ? c.getLong(ti) : 0;
                            int pct = tot > 0 ? (int) Math.min(99, (dl * 100L) / tot) : 0;
                            reportUpdateProgress("downloading", pct);
                            progressHandler.postDelayed(this, 250);
                        }
                    }
                } catch (RuntimeException ignored) {
                } finally {
                    if (c != null) c.close();
                }
            }
        };
        progressHandler.postDelayed(progressPoller, 250);
    }

    private boolean canInstallPackages() {
        return Build.VERSION.SDK_INT < 26 || getPackageManager().canRequestPackageInstalls();
    }

    private void ensureDownloadReceiver() {
        if (downloadReceiver != null) return;
        downloadReceiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                if (intent == null || !DownloadManager.ACTION_DOWNLOAD_COMPLETE.equals(intent.getAction())) return;
                long id = intent.getLongExtra(DownloadManager.EXTRA_DOWNLOAD_ID, -1);
                if (id == -1 || id != updateDownloadId) return;
                onUpdateDownloadComplete(id);
            }
        };
        // ACTION_DOWNLOAD_COMPLETE comes from the system DownloadManager process, so the receiver must be exported.
        ContextCompat.registerReceiver(this, downloadReceiver,
                new IntentFilter(DownloadManager.ACTION_DOWNLOAD_COMPLETE),
                ContextCompat.RECEIVER_EXPORTED);
    }

    private void startUpdateDownload(String url) {
        if (!isAllowedUpdateUrl(url)) return;
        DownloadManager dm = (DownloadManager) getSystemService(Context.DOWNLOAD_SERVICE);
        File target = updateFile();
        if (dm == null || target == null) {
            reportUpdateError("Загрузка недоступна на этом устройстве");
            return;
        }
        try {
            if (updateDownloadId != -1) {
                dm.remove(updateDownloadId);
                updateDownloadId = -1;
            }
            if (target.exists() && !target.delete()) {
                reportUpdateError("Не удалось удалить старый файл обновления");
                return;
            }
            pendingInstall = false;
            askedInstallPermission = false;
            ensureDownloadReceiver();

            DownloadManager.Request req = new DownloadManager.Request(Uri.parse(url));
            req.setTitle("PhoneDeck");
            req.setDescription("Скачиваю обновление");
            req.setMimeType(APK_MIME);
            req.setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE);
            req.setDestinationInExternalFilesDir(this, Environment.DIRECTORY_DOWNLOADS, UPDATE_FILE_NAME);
            updateDownloadId = dm.enqueue(req);
            reportUpdateProgress("downloading", 0);
            startProgressPoll(updateDownloadId);
        } catch (RuntimeException e) {
            updateDownloadId = -1;
            reportUpdateError("Не удалось начать загрузку: " + e.getMessage());
        }
    }

    private void onUpdateDownloadComplete(long id) {
        stopProgressPoll();
        updateDownloadId = -1;
        DownloadManager dm = (DownloadManager) getSystemService(Context.DOWNLOAD_SERVICE);
        if (dm == null) {
            reportUpdateError("Загрузка недоступна на этом устройстве");
            return;
        }
        int status = -1;
        int reason = 0;
        Cursor c = null;
        try {
            c = dm.query(new DownloadManager.Query().setFilterById(id));
            if (c != null && c.moveToFirst()) {
                int si = c.getColumnIndex(DownloadManager.COLUMN_STATUS);
                int ri = c.getColumnIndex(DownloadManager.COLUMN_REASON);
                if (si >= 0) status = c.getInt(si);
                if (ri >= 0) reason = c.getInt(ri);
            }
        } catch (RuntimeException e) {
            status = -1;
        } finally {
            if (c != null) c.close();
        }
        if (status != DownloadManager.STATUS_SUCCESSFUL) {
            reportUpdateError(status == -1
                    ? "Загрузка отменена"
                    : "Ошибка загрузки обновления (код " + reason + ")");
            return;
        }
        askedInstallPermission = false;
        if (resumed) {
            tryInstallUpdate();
        } else {
            // activity starts from the background are blocked: finish when the user returns
            pendingInstall = true;
        }
    }

    private void tryInstallUpdate() {
        File apk = updateFile();
        if (apk == null || !apk.isFile() || apk.length() == 0) {
            reportUpdateError("Файл обновления не найден");
            return;
        }
        if (!canInstallPackages()) {
            if (askedInstallPermission) {
                askedInstallPermission = false;
                reportUpdateError("Нет разрешения на установку приложений");
                return;
            }
            try {
                Intent s = new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + getPackageName()));
                askedInstallPermission = true;
                pendingInstall = true;
                startActivity(s);
            } catch (ActivityNotFoundException | SecurityException e) {
                askedInstallPermission = false;
                pendingInstall = false;
                reportUpdateError("Не удалось открыть настройки разрешений");
            }
            return;
        }
        askedInstallPermission = false;
        try {
            Uri uri = FileProvider.getUriForFile(this, getPackageName() + ".files", apk);
            Intent i = new Intent(Intent.ACTION_VIEW);
            i.setDataAndType(uri, APK_MIME);
            i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(i);
            reportUpdateProgress("installing", 100);
        } catch (ActivityNotFoundException | IllegalArgumentException | SecurityException e) {
            reportUpdateError("Не удалось запустить установку: " + e.getMessage());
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

        /** The page calls this once its script has initialized (after takePendingLink()). */
        @JavascriptInterface
        public void ready() {
            runOnUiThread(() -> {
                if (webView == null) return;
                pageLoaded = true;
                String link;
                synchronized (linkLock) {
                    link = pendingLink;
                    pendingLink = null;
                }
                if (link != null) {
                    callJs("window.PhoneDeckApp && window.PhoneDeckApp.onLink(" + jsString(link) + ")");
                }
            });
        }

        @JavascriptInterface
        public String appVersion() {
            return BuildConfig.VERSION_NAME;
        }

        /**
         * Returns to the bundled launcher page. Needed because Chromium blocks http -> file
         * navigation initiated by page JS. Only a sanitized query string is passed through.
         */
        @JavascriptInterface
        public void goHome(String query) {
            String q = (query != null && HOME_QUERY.matcher(query).matches()) ? query : "";
            runOnUiThread(() -> {
                if (webView != null) {
                    webView.loadUrl(START_URL + q);
                }
            });
        }

        @JavascriptInterface
        public void openExternal(String url) {
            runOnUiThread(() -> openExternalUrl(url));
        }

        /** Downloads a release APK from GitHub and hands it to the system installer. */
        @JavascriptInterface
        public void installUpdate(String url) {
            if (!isAllowedUpdateUrl(url)) return;
            runOnUiThread(() -> startUpdateDownload(url));
        }
    }
}
