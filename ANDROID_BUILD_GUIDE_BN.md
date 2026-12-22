# DegenView Android — সম্পূর্ণ সোর্স কোড ও APK বিল্ড গাইড (বাংলা)

এই প্রজেক্টটি ডেস্কটপ **DegenView (`v0.6.0-rc.40`)**-এর মূল **Rust + `egui`/`eframe` + `wgpu` (Vulkan / OpenGL ES 3.0)** সোর্স কোডের **১০০% হুবহু (Same-to-Same) নেটিভ Android সংস্করণ**। কোনো ওয়েব ভিউ বা আংশিক রি-রাইট করা হয়নি — ডেস্কটপের সম্পূর্ণ ইঞ্জিন সরাসরি নেটিভ `libdegenview.so` (`arm64-v8a` / `x86_64`) হিসেবে Android **`GameActivity`**-এর ভেতরে চলে।

---

## ১. কী কী ফিচার ১০০% অক্ষুণ্ণ রয়েছে?

- **সবগুলো ১৮টি চার্ট টাইপ (All 18 Chart Types):** Candlestick, Hollow Candles, Bar (OHLC), Line, Line with Markers, Step Line, Area, HLC Area, Baseline, Columns, High-Low, Volume Candles, Heikin Ashi, Renko, Line Break, Kagi, Point & Figure, Range Bars।
- **সবগুলো ৮০+ ড্রয়িং টুল (All 80+ Drawing Tools — ১০০% অপরিবর্তিত):**
  - Lines, Rays, Extended Line, Trend Angle, Horizontal/Vertical/Cross Lines, Parallel/Regression/Flat/Disjoint Channels, Andrews/Schiff/Modified/Inside Pitchforks।
  - Fibonacci Retracement, Trend-Based Fib Extension, Fib Channel, Time Zone, Speed Resistance Fan/Arcs, Fib Spiral, Circles, Wedge + Gann Box/Square/Fan।
  - XABCD, Cypher, Head & Shoulders, ABCD, Triangle, Three Drives, Elliott Waves (Impulse, Correction, Triangle, Double/Triple Combo), Cyclic Lines, Time Cycles, Sine Line।
  - Long/Short Position, Forecast, Bars Pattern, Ghost Feed, Sector, Anchored VWAP, Fixed/Anchored Volume Profile, Price/Date Range।
  - Brush, Highlighter, Arrows, Shapes (Rectangle, Rotated Rectangle, Path, Circle, Ellipse, Polyline, Triangle, Arc, Curve, Double Curve)।
  - Text, Comment, Price Label, Flag, Pin, Note, Price Note, Callout, Signpost, Table, Image, X/Post Card + Magnet (Weak/Strong), Keep Drawing, Lock All, Hide All।
- **২৫+ বিল্ট-ইন ইন্ডিকেটর ও ওভারলে + কাস্টম টেমপ্লেট।**
- **সম্পূর্ণ Pine Script® v6 Studio:** কোড এডিটর, কম্পাইলার, রানটাইম, স্টেপ-বাই-স্টেপ ডিবাগার (Debugger), এবং ফ্লেমগ্রাফ প্রোফাইলার (Profiler) + AI Assistant।
- **লাইভ মার্কেট ডেটা ও মাল্টি-এক্সচেঞ্জ সাপোর্ট:** Crypto (Binance, Bybit, Coinbase, Kraken, OKX, Gate.io, MEXC, DEX Screener, CoinGecko, CoinMarketCap), Stocks/ETFs (Alpaca, SEC EDGAR Financials), Forex/Metals/CFDs (Oanda), Prediction Markets (Polymarket, Kalshi)।
- **পেপার ট্রেডিং, লাইভ ব্রোকার ইন্টিগ্রেশন ও পোর্টফোলিও ট্র্যাকার + CSV ইমপোর্ট/এক্সপোর্ট।**
- **প্রাইস অ্যালার্ট, Pine Script অ্যালার্ট ও Webhook ডেলিভারি:** Android `NotificationChannel` এবং ২৪/৭ ব্যাকগ্রাউন্ড মনিটরিংয়ের জন্য `AlertForegroundService` সহ।
- **চার্ট স্ক্রিনশট ও শেয়ারিং:** সরাসরি ফোনের গ্যালারিতে (`Pictures/DegenView`) সেভ, ক্লিপবোর্ডে PNG কপি, এবং Android Share Sheet (WhatsApp, Telegram, X/Twitter, Discord)-এ শেয়ার।
- **মোবাইল টাচ ও স্ক্রিন অপ্টিমাইজেশন:**
  - ২-আঙুলে পিঞ্চ-টু-জুম (Pinch-to-Zoom) ও প্যানিং, লং-প্রেসে ড্রয়িং ফ্লাইআউট মেনু ও ভ্যালু টুলটিপ।
  - Portrait ও Landscape দুই মোডেই স্বয়ংক্রিয় অ্যাডাপ্টিভ লেআউট (কোনো টুলবার বা ড্রয়িং বাটন বাদ পড়ে না — প্রয়োজনে টাচ-স্ক্রল হয়)।
  - ক্যামেরা নচ/পাঞ্চ-হোল ও ভার্চুয়াল কিবোর্ডের জন্য স্বয়ংক্রিয় Safe-Area এবং কুইক `Paste` বাটন।
  - সব API Key ও ব্রোকার টোকেন হার্ডওয়্যার-সুরক্ষিত **`AndroidKeyStore` (AES-256-GCM)** এনক্রিপশনে সংরক্ষিত থাকে।
- **বাদ দেওয়া ডেস্কটপ-ওনলি অংশ (আপনার নির্দেশনা অনুযায়ী):** MCP HTTP Server, macOS iCloud Sync এবং ডেস্কটপ বাইনারি Self-Updater মোবাইলে নিষ্ক্রিয় রাখা হয়েছে।

---

## ২. পদ্ধতি ১: কম্পিউটার ছাড়াই GitHub Actions দিয়ে ১ ক্লিকে APK তৈরি (সবচেয়ে সহজ!)

আপনার পিসিতে যদি বড় র‍্যাম বা Android Studio সেটআপ না থাকে, তবুও আপনি সরাসরি GitHub-এর ফ্রি ক্লাউড সার্ভারে APK বিল্ড করতে পারবেন:

1. এই ফোল্ডারের সব ফাইল আপনার একটি নতুন GitHub রিপোজিটরিতে (`main` ব্রাঞ্চে) আপলোড বা `git push` করুন।
2. রিপোজিটরির ভেতরে `.github/workflows/android-apk.yml` ফাইলটি আগে থেকেই রেডি করা আছে।
3. GitHub রিপোজিটরির **`Actions`** ট্যাবে যান -> **`Build DegenView Android APK`** ওয়ার্কফ্লো সিলেক্ট করুন (অথবা পুশ করার সাথে সাথেই অটোমেটিক বিল্ড শুরু হয়ে যাবে)।
4. বিল্ড শেষ হলে ঐ রানের নিচে **`Artifacts`** সেকশন থেকে **`DegenView-Android-Release-APK`** ডাউনলোড করে আনজিপ করলেই রেডি `.apk` ফাইল পেয়ে যাবেন!

---

## ৩. পদ্ধতি ২: Android Studio দিয়ে নিজের কম্পিউটারে APK তৈরি (Windows / macOS / Linux)

### পূর্বশর্ত (Prerequisites)
1. **Android Studio (Ladybug / Meerkat বা নতুন)** ইনস্টল করুন।
2. Android Studio -> **Settings -> Languages & Frameworks -> Android SDK -> SDK Tools** ট্যাব থেকে নিচের দুটি টিক দিয়ে ইনস্টল করুন:
   - **Android SDK Build-Tools 35** ও **Android 15 (API 35) SDK Platform**
   - **NDK (Side by side)** — ভার্সন **`27.2.12479018`**
3. **Rust Toolchain (`1.95+`)** ইনস্টল করুন ([https://rustup.rs](https://rustup.rs)) এবং টার্মিনাল/পাওয়ারশেলে নিচের কমান্ডটি চালান:
   ```bash
   rustup update stable
   rustup target add aarch64-linux-android
   ```
   *(যদি Android Studio-র পিসি এমুলেটরে চালাতে চান, তাহলে অতিরিক্ত `rustup target add x86_64-linux-android` দিন।)*

### Android Studio-তে ওপেন ও বিল্ড করার ধাপ
1. Android Studio ওপেন করে **`Open`** ক্লিক করুন এবং এই **`DegenView-Android`** মূল ফোল্ডারটি সিলেক্ট করুন।
2. Gradle Sync শেষ হওয়া পর্যন্ত অপেক্ষা করুন।
3. ওপরের মেনু থেকে **`Build -> Build Bundle(s) / APK(s) -> Build APK(s)`** ক্লিক করুন!
   - `app/build.gradle.kts` স্বয়ংক্রিয়ভাবে Android NDK 27 ও `cargo` ব্যবহার করে Rust কোড কম্পাইল করে `libdegenview.so` তৈরি করবে এবং APK-এর ভেতরে যুক্ত করে দেবে।
4. অথবা টার্মিনাল থেকে সরাসরি অপ্টিমাইজড Release APK তৈরি করতে চালান:
   ```bash
   ./gradlew assembleRelease
   ```
   *(Windows-এ: `gradlew.bat assembleRelease`)*
5. বিল্ড শেষ হলে আপনার APK পাওয়া যাবে এখানে:
   - **Release APK:** `app/build/outputs/apk/release/app-release.apk`
   - **Debug APK:** `app/build/outputs/apk/debug/app-debug.apk`

---

## ৪. প্রোডাকশন কি-স্টোর দিয়ে সাইন করা (Google Play / নিজস্ব ডিস্ট্রিবিউশন)

ডিফল্টভাবে `assembleRelease` ডিবাগ সাইনিং কি ব্যবহার করে যাতে আপনি সাথে সাথে ফোনে ইনস্টল করে টেস্ট করতে পারেন। Play Store বা পাবলিক রিলিজের জন্য Android Studio-র **`Build -> Generate Signed App Bundle or APK...`** মেনু থেকে আপনার নিজস্ব `.jks` / `.keystore` সিলেক্ট করে সাইন করে নিন।

---

## ৫. প্রজেক্টের প্রধান Android ফাইলসমূহ

| ফাইল পাথ | কাজ |
|---|---|
| `Cargo.toml` ও `.cargo/config.toml` | Android `cdylib` (`libdegenview.so`), `GameActivity`, `jni`, TLS root CA এবং Android 15 16KB পেজ অ্যালাইনমেন্ট কনফিগারেশন |
| `src/lib.rs` | `android_main(AndroidApp)`, `run_gui_android` ও `nativeStartAlertAgent` JNI এক্সপোর্ট |
| `src/service/system/android.rs` | Rust <-> Kotlin JNI ব্রিজ (Keystore, Notifications, Foreground Service, SAF File Picker, MediaStore/Share, Clipboard, IME, Safe Insets) |
| `src/app/mod.rs` ও `src/app/window.rs` | ডেস্কটপের মাল্টি-উইন্ডো ভিউপোর্টকে Android-এর সিঙ্গেল-স্ক্রিন ফুলস্ক্রিন ওভারলে স্ট্যাক ও ব্যাক-বাটন নেভিগেশনে রূপান্তর |
| `src/ui/chart/card/navigation.rs` | ২-আঙুলে পিঞ্চ-টু-জুম ও টাচ প্যানিং |
| `src/ui/workspace/tool_sidebar.rs` ও `src/ui/kit/bar/mod.rs` | ছোট মোবাইল স্ক্রিনে সব ৮০+ ড্রয়িং টুল এবং টপ টুলবার বাটন টাচ-স্ক্রলযোগ্য রাখা |
| `app/build.gradle.kts` | স্বয়ংক্রিয় Cargo + NDK বিল্ড টাস্ক ও `androidx.games:games-activity:4.4.0` কনফিগারেশন |
| `app/src/main/AndroidManifest.xml` | পারমিশন, `MainActivity`, `AlertForegroundService`, `BootReceiver` ও `FileProvider` |
| `app/src/main/java/es/nico/degenview/DegenViewBridge.kt` | `AndroidKeyStore` AES-256-GCM এনক্রিপশন, নোটিফিকেশন, ফাইল পিকার/এক্সপোর্টার ও ক্লিপবোর্ড ইমপ্লিমেন্টেশন |
| `.github/workflows/android-apk.yml` | ক্লাউডে অটোমেটিক APK তৈরির GitHub Actions ওয়ার্কফ্লো |
