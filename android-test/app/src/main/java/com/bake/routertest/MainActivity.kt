package com.bake.routertest

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.os.Bundle
import android.speech.tts.TextToSpeech
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.widget.Toast
import java.io.File
import java.util.Locale

class MainActivity : Activity(), LocationListener {
    companion object {
        init { System.loadLibrary("bake_router_android") }
        private const val LOCATION_PERMISSION = 41
    }

    private external fun nativeLoadGraph(path: String): String
    private external fun nativeRoute(fromLat: Double, fromLon: Double, toLat: Double, toLon: Double): String

    private lateinit var web: WebView
    private lateinit var locationManager: LocationManager
    private var lastLocation: Location? = null
    private var tts: TextToSpeech? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        web = WebView(this)
        web.settings.javaScriptEnabled = true
        web.settings.domStorageEnabled = true
        web.settings.userAgentString = web.settings.userAgentString + " BAKE-ROUTER-TEST/0.1"
        web.webChromeClient = WebChromeClient()
        web.addJavascriptInterface(NavBridge(), "Android")
        setContentView(web)
        web.loadUrl("file:///android_asset/index.html")

        tts = TextToSpeech(this) { status ->
            if (status == TextToSpeech.SUCCESS) tts?.language = Locale("ru", "RU")
        }

        Thread {
            try {
                val graphFile = File(filesDir, "shymkent.brg")
                if (!graphFile.exists()) assets.open("shymkent.brg").use { input ->
                    graphFile.outputStream().use { output -> input.copyTo(output) }
                }
                val status = nativeLoadGraph(graphFile.absolutePath)
                runOnUiThread { Toast.makeText(this, status, Toast.LENGTH_LONG).show() }
            } catch (e: Exception) {
                runOnUiThread {
                    Toast.makeText(this, "Граф дорог не загружен: ${e.message}", Toast.LENGTH_LONG).show()
                }
            }
        }.start()

        locationManager = getSystemService(LOCATION_SERVICE) as LocationManager
        if (checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION), LOCATION_PERMISSION)
        } else startGps()
    }

    private fun startGps() {
        try {
            if (checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED &&
                checkSelfPermission(Manifest.permission.ACCESS_COARSE_LOCATION) != PackageManager.PERMISSION_GRANTED) return
            locationManager.requestLocationUpdates(LocationManager.GPS_PROVIDER, 1000L, 3f, this)
            lastLocation = locationManager.getLastKnownLocation(LocationManager.GPS_PROVIDER)
        } catch (_: Exception) { }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == LOCATION_PERMISSION && grantResults.any { it == PackageManager.PERMISSION_GRANTED }) startGps()
    }

    override fun onLocationChanged(location: Location) {
        lastLocation = location
        if (::web.isInitialized) web.evaluateJavascript("window.updateLocation(${location.latitude},${location.longitude},${location.accuracy})", null)
    }

    override fun onProviderEnabled(provider: String) {}
    override fun onProviderDisabled(provider: String) {}

    inner class NavBridge {
        @JavascriptInterface
        fun routeTo(latitude: Double, longitude: Double): String {
            val current = lastLocation ?: return """{"ok":false,"error":"Ожидается GPS-позиция"}"""
            return nativeRoute(current.latitude, current.longitude, latitude, longitude)
        }

        @JavascriptInterface
        fun speak(message: String) {
            runOnUiThread { tts?.speak(message, TextToSpeech.QUEUE_FLUSH, null, "bake-nav") }
        }

        @JavascriptInterface
        fun currentPosition(): String {
            val p = lastLocation ?: return ""
            return "${p.latitude},${p.longitude}"
        }
    }

    override fun onDestroy() {
        if (::locationManager.isInitialized) locationManager.removeUpdates(this)
        tts?.shutdown()
        web.destroy()
        super.onDestroy()
    }
}
