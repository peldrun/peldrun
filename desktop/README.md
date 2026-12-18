# PELDRUN Desktop — دليل البناء والتشغيل والإصدار

تطبيق سطح مكتب لـ PELDRUN. **لا يستخدم Electron**. الغلاف الآن برنامج أصلي مكتوب بـ **Rust** (`launcher`) يقوم بـ:

1. تشغيل **الباك إند** (FastAPI على Python مدمج) و**الواجهة** (Next.js بوضع standalone على Node مدمج) كعمليتين محليتين.
2. تقديم التطبيق في **متصفح النظام الافتراضي** عبر reverse proxy على عنوان ثابت: `http://127.0.0.1:13088`.
3. حماية الجلسة، ومنع التشغيل المزدوج، وتنظيف العمليات الفرعية عند الإغلاق.

لا توجد نافذة تطبيق مدمجة (WebView). الواجهة تُفتح في تبويب متصفح، والتحكم بالتطبيق (فتح/خروج) يتم من أيقونة الـ tray.

> **اقرأ قسم «الحالة والقيود المعروفة» (القسم 11) قبل الاعتماد على أي خطوة تغليف أو إصدار.**
> الـ launcher نفسه مُختبر على **Windows x64 فقط**. مسار الإصدار عبر GitHub Actions ما زال غير متسق مع مسار البناء الموثّق هنا.

---

## 1. حالة المنصات

| النظام | الـ launcher | Splash | Tray (للخروج والفتح) | اختُبر فعلياً |
| --- | --- | --- | --- | --- |
| Windows x64 | جاهز | أصلي (Win32) | يعمل | نعم (Gate 2 و Gate 3) |
| Linux x64 / arm64 | يُبنى ويُفحص في CI | لا (رسالة في stderr) | **لا يعمل حالياً** (القسم 11) | لا |
| macOS arm64 / x64 | يُبنى ويُفحص في CI | لا | لا يوجد | لا |
| Windows arm64 | غير مدعوم | — | — | — |

لا يُعتبر أي نظام مدعوماً قبل تجربة تثبيت وتشغيل حقيقية عليه (قرار D8).

---

## 2. المعمارية

```
المتصفح ──► http://127.0.0.1:13088   (المنفذ الثابت الوحيد = الـ origin)
              │
              │  launcher (Rust): فحص Host/Origin/الكوكي، ثم التوجيه
              ├── /api  و /api/*  ──► الباك إند   (منفذ داخلي ديناميكي على 127.0.0.1)
              └── كل ما عداه      ──► الواجهة     (منفذ داخلي ديناميكي على 127.0.0.1)
```

- كل المقابس مربوطة بـ `127.0.0.1` فقط، ولا شيء ظاهر للشبكة.
- **المنفذ العام 13088 ثابت ولا يتغير**: هو جزء من الـ origin، وتغييره يمحو `localStorage` والكوكيز. إن كان مشغولاً يفشل الإقلاع برسالة واضحة.
- الباك إند يربط المنفذ `0` بنفسه ويكتب رقمه في ملف (`run/backend.port`). الواجهة تأخذ منفذاً محجوزاً وتُعاد المحاولة حتى 3 مرات عند التعارض.
- الـ proxy يمرّر SSE وبقية الاستجابات الطويلة بلا تخزين مؤقت، ويدعم ترقية WebSocket.

### مراحل الإقلاع (تظهر في الـ splash وفي `run/status.json`)

`فحص التثبيت` ← `التحقق من البيئة` ← `Python` ← `Node` ← `Playwright` ← `الباك إند` ← `الواجهة` ← `فحص المسارات عبر الـ proxy` ← `فتح المتصفح`

المهل: منفذ الباك إند 60 ث، صحة الباك إند 180 ث، جاهزية الواجهة 120 ث (300 ث في وضع التطوير).

### ما يفعله الـ launcher

| الوظيفة | الملف |
| --- | --- |
| اكتشاف الموارد (تطوير / مُحزَّم) | `launcher/src/paths.rs` |
| قراءة `env.json` وتحديد Python وNode | `launcher/src/runtime.rs` |
| تشغيل العمليات وسجلاتها وإيقافها | `launcher/src/services.rs` |
| احتواء العمليات (Job Object على Windows، مجموعات العمليات على Unix) | `launcher/src/job.rs` |
| الـ reverse proxy | `launcher/src/proxy.rs` |
| الجلسة والتحقق (الكوكي، التذكرة، Host/Origin) | `launcher/src/security.rs` |
| منع التشغيل المزدوج | `launcher/src/single_instance.rs` |
| تسليم التشغيل الثاني للنسخة الأولى (IPC) | `launcher/src/activate.rs` |
| حالة الإقلاع | `launcher/src/status.rs` |
| الـ tray / الـ splash | `tray.rs`, `tray_unix.rs`, `ui/splash.rs`, `splash_unix.rs` |

---

## 3. محتويات المجلد

```
desktop/
  launcher/               مشروع Rust (Cargo.toml, Cargo.lock, Packager.toml, src/)
  scripts/
    prepare-env.mjs       بيئة Python المثبّتة + Node + Chromium + env.json
    prepare-code.mjs      الباك إند والإعدادات (مع تفريغ المفاتيح) + byte-compile
    prepare-frontend.mjs  بناء الواجهة standalone
    stage-packaged.mjs    تجميع شجرة مُحزَّمة قابلة للتشغيل بدون مثبّت
    lock-env.mjs          توليد locks/*.txt من backend/requirements.txt (يحتاج uv)
    security-tests.mjs    مصفوفة الأمان (16 فحصاً) على launcher حقيقي
    backend-smoke.py      تشغيل الباك إند والتحقق من /api/health
    lib/node-runtime.mjs  تنزيل Node والتحقق من sha256
    prepare-runtime.*     مسار قديم/بديل غير موثّق بالأقفال (انظر القسم 11)
  locks/                  أقفال الحزم بإصدارات وبصمات sha256 لكل منصة
  env-config.json         وسم Python (PBS) وإصدار Node وبصماته، وأعلام البيئة
  installer/online.nsi    مثبّت Windows خفيف (ينزّل الحزمة)
  assets/icons/           الأيقونات
  docs/                   security.md, CODE_SIGNING.md, desktop-audit/ (تاريخي)
```

الملفات التي تُولَّد ولا تُرفع إلى git: `build/`، `.cache/`، `launcher/target/`، `launcher/.dev-data/`.

---

## 4. الطبقات

| الطبقة | المحتوى | يُنتجها |
| --- | --- | --- |
| **launcher** | الملف التنفيذي (Rust) | `cargo build --release` |
| **env** | Python 3.12 (python-build-standalone) + حزم الباك إند من الأقفال + Node 22 + Chromium (Playwright) | `prepare-env.mjs` |
| **code** | `backend/` و`config/` (بعد تفريغ المفاتيح) | `prepare-code.mjs` |
| **frontend** | Next.js standalone | `prepare-frontend.mjs` |

- **الإصدارات مثبّتة بالكامل**: وسم Python في `env-config.json` (`pbsTag`)، وNode بإصدار وsha256 لكل منصة، وحزم Python من `locks/*.txt` وتُثبَّت بـ `pip install --require-hashes --no-deps`.
- **معرّف البيئة (`env.json.id`)** بصمة تضم القفل وإصدار Python وإصدار Node ومراجعة البيئة والأعلام.
- `env.json` هو العقد بين البناء والـ launcher: الحقول `id` و`platform` و`python` و`node` و`nodeVersion` و`verified`. الـ launcher يرفض البيئة إن اختلفت منصتها أو إصدار Node عمّا في الملف.
- في الوضع المُحزَّم لا يستخدم الـ launcher `PATH` أبداً لإيجاد Python أو Node.

---

## 5. المتطلبات

| الأداة | للغرض |
| --- | --- |
| Node **22** | سكربتات `desktop/scripts` وبناء الواجهة (ثبّت CI على 22) |
| Rust (stable) | بناء الـ launcher |
| `uv` | `npm run lock` فقط |
| `cargo-packager` | بناء المثبّتات |
| NSIS | المثبّت الخفيف على Windows |
| Linux فقط | `libgtk-3-dev libappindicator3-dev libxdo-dev` |
| اتصال بالإنترنت وقت البناء | تنزيل Python وNode وChromium وخطوط Google (`next/font/google`) |

لا حاجة لـ `npm install` داخل `desktop/`: ملف `package.json` فيه سكربتات فقط بلا اعتماديات.
البيئة خاصة بكل نظام ومعمارية، فابنِها على المنصة الهدف نفسها.

---

## 6. التطوير والبناء المحلي

**التطوير اليومي لا يتغير**: استمر بتشغيل الباك إند والواجهة كما تفعل (`start-backend.ps1` و`next dev`). سكربتات `desktop/` أدوات بناء لا تُشحن مع التطبيق.

**تشغيل الـ launcher من نسخة المستودع (وضع التطوير)**

```
cd desktop
node scripts/prepare-env.mjs            # مرة واحدة (أضف PELDRUN_SKIP_BROWSERS=1 للتسريع)
cargo run --manifest-path launcher/Cargo.toml
```

في وضع التطوير: الباك إند من `backend/` مباشرة، والواجهة من `desktop/build/frontend` إن وُجدت وإلا `next dev` من `frontend/`، والحالة والسجلات في `launcher/.dev-data/`. نسخة debug تُبقي نافذة الـ console وتتوقف بزر Enter.

**بناء شجرة مُحزَّمة وتجربتها بدون مثبّت**

```
cd desktop
node scripts/prepare-env.mjs
node scripts/prepare-code.mjs
node scripts/prepare-frontend.mjs
cargo build --release --manifest-path launcher/Cargo.toml
node scripts/stage-packaged.mjs --release        # الناتج: desktop/build/packaged
./build/packaged/peldrun-launcher                # peldrun-launcher.exe على Windows
```

اختصارات: `npm run prepare:all` و`npm run launcher` و`npm run stage`.

**ما الذي يلتقطه البناء تلقائياً، وما الذي يحتاج تدخلاً**

| إذا فعلت هذا | افعل هذا |
| --- | --- |
| أضفت مكتبة Python | عدّل `backend/requirements.txt` ثم `pip install uv` ثم `cd desktop && npm run lock` وارفع `locks/`. يتغير معرّف البيئة وهذا مقصود. فحص `lock-check` في CI يفشل إن نسيت |
| أضفت ملفات خارج `backend/` و`frontend/` و`config/` | أضفها في `prepare-code.mjs` وفي `Packager.toml` |
| كتبت ملفات بجانب الكود | **تفشل في التثبيت المُحزَّم** (مجلد التثبيت للقراءة فقط في أغلب الحالات). استخدم `PELDRUN_STORAGE_ROOT` أو مجلد بيانات المستخدم |
| استوردت وحدة خاصة بـ Windows | تكسر macOS وLinux. فحص `backend-smoke` في CI يلتقطه |
| أردت تغيير المنفذ 13088 | **لا تفعل بعد النشر**: يمحو بيانات المتصفح للمستخدمين |

---

## 7. الاختبارات

```
# الـ launcher (نفس فحص CI: التحذيرات أخطاء)
cd desktop/launcher
cargo clippy --all-targets -- -D warnings
cargo test

# مصفوفة الأمان (تشغّل launcher حقيقياً وتتحقق من إغلاقه النظيف)
cargo build --manifest-path desktop/launcher/Cargo.toml
node desktop/scripts/security-tests.mjs                 # وضع التطوير
node desktop/scripts/stage-packaged.mjs
node desktop/scripts/security-tests.mjs --packaged      # الشجرة المُحزَّمة

# الباك إند وحده
python desktop/scripts/backend-smoke.py
```

مصفوفة الأمان تغطي 16 فحصاً: رفض الطلب بلا كوكي (401)، وHost مزوّر (421)، وOrigin أجنبي أو غائب في الطلبات غير الآمنة (403)، والتذكرة الخاطئة أو المعاد استخدامها (403)، ووصول مباشر للباك إند بلا رمز داخلي (403)، والإغلاق النظيف وتحرير المنافذ. اجتازتها كلها على Windows x64 في الوضعين.

**غير مغطى بعد**: تدفقات SSE الطويلة وأدوات الوكيل (تنفيذ الكود، الصدفة، MCP) من البداية للنهاية، وأي تشغيل على Linux أو macOS.

---

## 8. التغليف والمثبّتات

الإعداد في `desktop/launcher/Packager.toml` (أداة `cargo-packager`):

| النظام | الصيغ |
| --- | --- |
| Windows | `nsis` و`wix` (مثبّت كامل بدون إنترنت) |
| macOS | `dmg` |
| Linux | `deb` و`appimage` |

```
cargo install cargo-packager --locked
cd desktop/launcher
cargo packager --release --formats nsis        # الناتج في launcher/dist
```

يتوقع `Packager.toml` أن تكون المخرجات التالية جاهزة قبل التغليف: `build/env/{python,node,browsers}` و`build/frontend` و`build/env.json` و`backend/`. أي شغّل `prepare-env` ثم `prepare-code` ثم `prepare-frontend` أولاً.

**المثبّت الخفيف (Windows)**: `installer/online.nsi` يضم الـ launcher فقط وينزّل حزمة الموارد من GitHub Releases. يحتاج NSIS ومكوّن `nsisunz`.

> ⚠ خطوات التغليف هذه موصوفة كما هي في الإعداد الحالي، ولم تُجرَّب end-to-end. راجع القسم 11 قبل الاعتماد عليها.

**التوقيع**: مؤجَّل. التفاصيل ومتطلبات كل نظام في `docs/CODE_SIGNING.md`. بدون توقيع: Windows يعرض SmartScreen، وmacOS يمنع التشغيل من Gatekeeper حتى يزيل المستخدم الحجر (`xattr -dr com.apple.quarantine`).

---

## 9. التشغيل عند المستخدم

| النظام | الخطوات |
| --- | --- |
| Windows | شغّل المثبّت (تثبيت لكل مستخدم بدون صلاحيات إدارية). التطبيق بلا نافذة console: الخروج من أيقونة الـ tray ← Exit |
| macOS | افتح `.dmg` واسحب التطبيق إلى Applications |
| Linux | `.deb` عبر `sudo apt install ./peldrun_*.deb`، أو `.AppImage` عبر `chmod +x` ثم تشغيله |
| Docker | `docker compose up --build` ثم افتح `http://127.0.0.1:3088` |

تشغيل نسخة ثانية لا يبدأ شيئاً جديداً: تُسلَّم المهمة للنسخة الأولى فتفتح المتصفح على الجلسة الجارية.

### أين تُحفظ البيانات (`<userData>`)

| النظام | المسار |
| --- | --- |
| Windows | `%APPDATA%\PELDRUN` |
| macOS | `~/Library/Application Support/PELDRUN` |
| Linux | `$XDG_CONFIG_HOME/PELDRUN` أو `~/.config/PELDRUN` |

```
<userData>/
  peldrun-home/storage/       المحادثات والذاكرة وقواعد البيانات   (أو PELDRUN_STORAGE_ROOT)
  logs/backend.log  frontend.log          (+ نسخة التشغيل السابقة بامتداد .1)
  run/backend.port  frontend.port  status.json
  launcher.log  launcher.log.1
  launcher.lock  launcher.ipc.json        (على Unix؛ والـ IPC أثناء التشغيل فقط)
```

> ملف `config/config.toml` (إعدادات المستخدم ومفاتيح API التي يحفظها من الواجهة) **ما زال يُقرأ ويُكتب بجوار الكود** داخل `resources/config` في التثبيت المُحزَّم، لا في `<userData>`. هذا قيد معروف (القسم 11).

---

## 10. الأمان

النموذج الكامل في `docs/security.md`. الخلاصة:

- **ثلاثة أسرار** من CSPRNG النظام: رمز الجلسة (كوكي `HttpOnly; SameSite=Strict`، مدة 24 ساعة)، وتذكرة bootstrap لمرة واحدة (صلاحيتها 600 ثانية من إقلاع الـ launcher)، ورمز داخلي بين الـ proxy والباك إند.
- **ترتيب الفحص في كل طلب**: Host مسموح (421)، ثم Origin مسموح إن وُجد (403)، ثم الطرق غير الآمنة تتطلب Origin (403)، ثم مسار التذكرة، ثم الكوكي (401).
- الباك إند محمي بغلاف ASGI يحقنه الـ launcher في أمر التشغيل ويرفض أي طلب بلا الرمز الداخلي (حتى WebSocket). لا يُعدَّل أي ملف داخل `backend/`.
- ترويسات `X-Forwarded-*` و`x-peldrun-*` القادمة من العميل تُحذف، والكوكي لا يصل إلى الباك إند ولا الواجهة.

**مخاطر متبقية** (موثّقة): منفذ الواجهة الداخلي بلا حارس (يخدم الهيكل فقط)، ولا CSP على مستوى السكربتات، وCORS في الباك إند ما زال مفتوحاً (الـ proxy يرفض الطلبات العابرة للـ origin قبل وصولها)، وأي عملية بنفس المستخدم داخل حدود الثقة.

**قبل أي إصدار علني**: جدّد مفاتيح `config/config.toml` وأزلها من المستودع (وقرّر تنظيف التاريخ). `prepare-code.mjs` يفرّغها من الحزمة فقط، ولا يمحوها من git.

---

## 11. الحالة والقيود المعروفة

يُحدَّث هذا القسم كلما أُغلق بند.

**يمنع إصداراً صالحاً**

- [ ] **مساران للبناء متعارضان.** `prepare-env/code/frontend/stage-packaged` (المثبّت بالأقفال والبصمات) و`prepare-runtime.*` (يُنزّل Python وNode أقدم وبلا تحقق، ولا يثبّت حزم الباك إند). workflow الإصدار `release.yml` يستخدم الثاني.
- [ ] **workflow قديم لـ Electron** (`desktop-release.yml`) ما زال يعمل على نفس الـ tag ويشير إلى ملفات محذوفة.
- [ ] `prepare-frontend.mjs` يقرأ `desktop/src/ports.json` المحذوف فيفشل فوراً.
- [ ] **الإعدادات داخل مجلد التثبيت**: تضيع عند الترقية أو إزالة التثبيت، وتفشل الكتابة عليها في AppImage و`.deb` وتكسر توقيع `.app`. و`Packager.toml` لا يضم `config/` أصلاً.
- [ ] **لا تنزيل ولا تحقق بصمات داخل الـ launcher.** مرحلة «التحقق من البيئة» تقرأ علم `verified` من `env.json` فقط ولا تحسب أي hash، والمثبّت الخفيف ينزّل ويفك الحزمة بلا تحقق.
- [ ] **المثبّت الخفيف**: استبدال الإصدار لا يطابق `APP_VERSION` فيطلب دائماً `v0.1.0`، وبنية الـ zip لا تطابق `resources/`، ولا يوجد `icon.ico` بجوار `online.nsi`.
- [ ] **الإصدار موزّع على 4 مصادر**: `Cargo.toml` و`Packager.toml` (0.1.0)، و`package.json` و`VERSION.json` (1.0.0)، والـ tag.

**يخصّ المنصات**

- [ ] Linux: الـ tray لا يعمل (إنشاء event loop من thread غير الرئيسي)، فلا نافذة ولا tray ولا وسيلة خروج. وأيقونة الـ tray غير مُغلَّفة، وتبعيات `.deb` ناقصة (GTK وappindicator وxdotool وxdg-utils).
- [ ] macOS: لا tray ولا splash ولا وسيلة خروج من `.app`، و`icon.icns` غير موجود، ولا entitlements ولا توقيع ولا notarization.
- [ ] Linux/macOS: لا يوجد احتواء للعمليات إن قُتل الـ launcher بقوة، وعمليات Chromium وأدوات الوكيل قد تنفلت من مجموعة العمليات.

**تحسينات مؤجلة**

- تحديث تلقائي (أُزيل `electron-updater` بلا بديل): الترقية يدوية حالياً.
- إيقاف رشيق للخدمات (حالياً `taskkill /F` على Windows، وSIGTERM ثم SIGKILL بعد ثانيتين على Unix) وإعادة تشغيل خدمة انهارت (حالياً انهيار أي خدمة يُنهي التطبيق كله).
- إعادة إصدار تذكرة bootstrap عند «Open» من الـ tray أو التشغيل الثاني، فبعد انتهاء الكوكي أو في متصفح آخر تظهر صفحة 401.
- ترحيل الإعدادات وقواعد البيانات بين الإصدارات.
- دعم `win32-arm64`.
- حسم رخصة المشروع (Apache-2.0 في `package.json` مقابل ما في README الجذر، القرار D9).

---

## 12. استكشاف الأخطاء

| العَرَض | ما يُفحص |
| --- | --- |
| «Cannot bind the public port 13088» | نسخة PELDRUN أخرى تعمل (وربما من مستخدم آخر)، أو برنامج يحجز المنفذ |
| صفحة `401 Unauthorized` في المتصفح | الكوكي منتهٍ أو من متصفح آخر. أنهِ PELDRUN من الـ tray وشغّله من جديد |
| «installation is incomplete» | `resources/env.json` غير موجود: التثبيت ناقص أو بُني بمسار غير `prepare-env` |
| «Environment was built for X but this machine is Y» | البيئة بُنيت على منصة مختلفة. أعد `prepare-env.mjs` على المنصة الهدف |
| «Embedded Node reports … but the manifest pins …» | `build/env` قديم. أعد `prepare-env.mjs` |
| «backend exited before reporting its port» | `logs/backend.log`. غالباً حزمة ناقصة أو خطأ استيراد |
| «stopped unexpectedly» | سجل الخدمة المذكور في الرسالة، ثم `launcher.log` |
| فشل `lock-check` في CI | غيّرت `requirements.txt` دون `npm run lock` |
| لا أيقونة tray / لا وسيلة خروج على Linux | القسم 11. أنهِ العملية يدوياً (`pkill peldrun-launcher`) |

للتشخيص: `launcher.log` أولاً، ثم `logs/backend.log` و`logs/frontend.log`، ثم `run/status.json` (المرحلة الحالية).

### متغيرات البيئة

**وقت التشغيل**

| المتغير | الأثر |
| --- | --- |
| `PELDRUN_STORAGE_ROOT` | مكان المحادثات والذاكرة (الافتراضي `<userData>/peldrun-home/storage`) |
| `PELDRUN_RESOURCES_DIR` | يفرض مجلد `resources/` لتجربة الشجرة المُحزَّمة بلا مثبّت |
| `PELDRUN_NO_BROWSER=1` | لا يفتح المتصفح (للاختبارات) |
| `PELDRUN_TEST_SECRETS_FILE` | يكتب الكوكي ورابط bootstrap إلى ملف (**للاختبار فقط، لا تضبطه في المثبّتات**) |
| `PELDRUN_ALLOW_UNCONTAINED=1` | يسمح بالتشغيل بدون احتواء العمليات (تطوير فقط) |

**وقت البناء**

| المتغير | الأثر |
| --- | --- |
| `PELDRUN_SKIP_BROWSERS=1` | بدون Chromium (للتجربة المحلية) |
| `PELDRUN_NO_ARCHIVE=1` | بدون أرشيف `.tar.gz` للبيئة |
| `PELDRUN_NO_TRIM=1` | إبقاء اختبارات الحزم داخل `site-packages` |
| `PELDRUN_ENV_URL_TEMPLATE` | عنوان استضافة أرشيف البيئة، مثل `…/releases/download/env-{id}/{file}` |
| `PELDRUN_PIP_INDEX_URL` | بديل لـ PyPI (مرآة) |
| `PELDRUN_PIP_TIMEOUT_MS` | سقف زمن pip (الافتراضي 30 دقيقة) |
| `PELDRUN_ENV_SOURCE` / `PELDRUN_ENV_STRICT` | مصدر الحزم (`pip` الافتراضي). غير `pip` ممنوع في CI ولا ينتج أرشيفاً إلا بإذن صريح |
| `PELDRUN_STANDALONE=1` | يفعّل `output: "standalone"` عند `next build` |

---

## 13. Docker (للخوادم)

```
docker compose up --build        # ثم http://127.0.0.1:3088
```

الباك إند بلا مصادقة وCORS مفتوح، لذلك تنشر الـ compose الواجهة على `127.0.0.1` فقط. لا تغيّرها إلى `0.0.0.0` دون مصادقة أمامها، وربط `docker.sock` بالحاوية يعادل صلاحيات root على المضيف.
الصور تُبنى في CI من `docker/backend.Dockerfile` و`docker/frontend.Dockerfile` (amd64 فقط).

---

## 14. وثائق إضافية

| الملف | المحتوى |
| --- | --- |
| `docs/security.md` | نموذج الأمان المحلي والاختبارات والمخاطر المتبقية |
| `docs/CODE_SIGNING.md` | متطلبات التوقيع لكل نظام (مؤجَّل) |
| `docs/desktop-audit/DECISIONS.md` | قرارات المعمارية D1–D9 |
| `docs/desktop-audit/GATE-2.md`, `GATE-3.md` | أدلة اجتياز مرحلتي الـ launcher والأمان على Windows |
| `docs/desktop-audit/RUNBOOK.md`, `inventory.*`, `DEPENDENCY-MAP.md` | تدقيق المرحلة الأولى. **يصف نظام Electron السابق وهو تاريخي فقط** |
