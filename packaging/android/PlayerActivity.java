package local.mpx.portable;

import android.app.Activity;
import android.content.ClipData;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Process;
import android.provider.DocumentsContract;
import android.view.WindowInsets;
import android.webkit.CookieManager;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicBoolean;

/** One bundled document, no navigation, native JS bridge or network permission. */
public final class PlayerActivity extends Activity {
    // Stable secure context for IndexedDB and WebCrypto. No URL is fetched.
    private static final String PAGE = "https://mpx.invalid/portable/";
    private static final int OPEN = 1;
    private WebView player;
    private ValueCallback<Uri[]> pending;

    private String document() throws IOException {
        try (InputStream in = getAssets().open("MPX Portable.html")) {
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            byte[] buffer = new byte[8192];
            int count;
            while ((count = in.read(buffer)) != -1) bytes.write(buffer, 0, count);
            return new String(bytes.toByteArray(), StandardCharsets.UTF_8);
        }
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        String html;
        try {
            html = document();
        } catch (IOException error) {
            Toast.makeText(this, "Cannot open the bundled player.", Toast.LENGTH_LONG).show();
            finish();
            return;
        }
        player = new WebView(this);
        player.setSaveEnabled(false);
        WebSettings settings = player.getSettings();
        settings.setBlockNetworkLoads(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setAllowFileAccessFromFileURLs(false);
        settings.setAllowUniversalAccessFromFileURLs(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setGeolocationEnabled(false);
        settings.setJavaScriptCanOpenWindowsAutomatically(false);
        settings.setDomStorageEnabled(true);
        settings.setJavaScriptEnabled(true);
        CookieManager.getInstance().setAcceptCookie(false);
        player.setWebViewClient(new WebViewClient() {
            private final AtomicBoolean opening = new AtomicBoolean(true);

            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                return true;
            }

            @Override public WebResourceResponse shouldInterceptRequest(WebView view,
                                                                        WebResourceRequest request) {
                // WebView 124 intercepts loadDataWithBaseURL's own data document.
                // This callback runs off the UI thread. Allow only that first load.
                if (request.isForMainFrame() && "data".equals(request.getUrl().getScheme())
                        && opening.compareAndSet(true, false)) {
                    return null;
                }
                return new WebResourceResponse("text/plain", "UTF-8", 403, "Blocked", null, null);
            }

            @Override public void onPageFinished(WebView view, String url) {
                // Some providers never intercept the bundled document.
                opening.set(false);
            }
        });
        player.setWebChromeClient(new WebChromeClient() {
            @Override public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> result,
                                                        FileChooserParams params) {
                if (pending != null || view != player || !PAGE.equals(view.getUrl())
                        || params.getMode() != FileChooserParams.MODE_OPEN_MULTIPLE
                        || params.isCaptureEnabled()) {
                    result.onReceiveValue(null);
                    return true;
                }
                pending = result;
                Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("*/*")
                        .putExtra(Intent.EXTRA_MIME_TYPES, new String[]{
                            "audio/*", "application/ogg", "video/mp4", "video/webm",
                            "image/jpeg", "image/png", "image/webp"})
                        .putExtra(Intent.EXTRA_LOCAL_ONLY, true)
                        .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                try {
                    startActivityForResult(picker, OPEN);
                } catch (RuntimeException unavailable) {
                    complete(null);
                    Toast.makeText(PlayerActivity.this, "Cannot open file picker.", Toast.LENGTH_SHORT).show();
                }
                return true;
            }
        });
        FrameLayout frame = new FrameLayout(this);
        frame.addView(player);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            frame.setOnApplyWindowInsetsListener((view, insets) -> {
                Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return WindowInsets.CONSUMED;
            });
        }
        setContentView(frame);
        player.loadDataWithBaseURL(PAGE, html, "text/html", "UTF-8", PAGE);
    }

    // Do not let a picker return a path, an arbitrary provider URL, or an
    // ungranted document readable with the app's own privileges.
    private Uri[] selection(Intent response) {
        ClipData clip = response.getClipData();
        int count = clip == null ? 1 : clip.getItemCount();
        if (count < 1 || count > 1024) return null;
        Uri[] result = new Uri[count];
        for (int i = 0; i < count; i++) {
            Uri uri = clip == null ? response.getData() : clip.getItemAt(i).getUri();
            if (uri == null || !"content".equals(uri.getScheme())
                    || !DocumentsContract.isDocumentUri(this, uri)
                    || checkUriPermission(uri, Process.myPid(), Process.myUid(),
                            Intent.FLAG_GRANT_READ_URI_PERMISSION) != PackageManager.PERMISSION_GRANTED) {
                return null;
            }
            result[i] = uri;
        }
        return result;
    }

    private void complete(Uri[] files) {
        ValueCallback<Uri[]> callback = pending;
        pending = null;
        if (callback != null) callback.onReceiveValue(files);
    }

    @Override protected void onActivityResult(int request, int status, Intent data) {
        super.onActivityResult(request, status, data);
        if (request != OPEN || pending == null) return;
        Uri[] files = null;
        if (status == RESULT_OK && data != null) {
            try {
                files = selection(data);
            } catch (RuntimeException invalid) {
                // Treat malformed or revoked results as an unsuccessful selection.
            }
            if (files == null) Toast.makeText(this, "Choose up to 1,024 local files.", Toast.LENGTH_SHORT).show();
        }
        complete(files);
    }

    @Override protected void onDestroy() {
        complete(null);
        if (player != null) {
            setContentView(new android.view.View(this));
            player.destroy();
            player = null;
        }
        super.onDestroy();
    }
}
