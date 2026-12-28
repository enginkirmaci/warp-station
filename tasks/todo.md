# Task List: Tools Plugin'leri

Source spec: [SPEC-tools-plugins.md](../SPEC-tools-plugins.md) (delta)
Capability map: [spec/capability-map-tools-plugins.md](../spec/capability-map-tools-plugins.md)
Plan: [tasks/plan.md](plan.md)
Tarih: 2026-12-27
Durum: tamamlandı (2026-12-27)

## Phase 1 — Sözleşme ve paketleme temeli

## Task 1: Core manifestte `surface`, `platforms` ve rezerve id'ler

**Description:** `PluginManifest`'i tool plugin'lerinin ihtiyaç duyduğu iki
alanla genişlet: `surface` (`rail`/`tools`) ve `platforms` (`linux`/`windows`
listesi). Rezerve id listesine beş tool id'sini ekle. Geçerli platform
`platforms` dışındaysa manifest ayrıştırılabilsin ama paket görünümü/aktivasyon
açık nedenle bloke olsun.

**Kabul kriterleri:**
- [x] `plugin.json` opsiyonel `surface` kabul eder (`"rail"` varsayılan, `"tools"`); başka değer açık hatayla reddedilir; alan executable/native/app-backed manifestlerde geçerlidir, bilinmeyen üst düzey alanlar yine yok sayılır.
- [x] Opsiyonel `platforms` boş olmayan, benzersiz `linux`/`windows` listesidir; bilinmeyen değer, boş liste ve yinelenen değer reddedilir; yoksa iki platform desteklenir.
- [x] Geçerli platform `platforms` dışındaysa manifest ayrıştırılır (geçerli platform runtime anahtarı aranmaz) ve `PluginPackage`/aktivasyon `plugin '<id>' is not available on <platform>` nedeniyle bloke olur.
- [x] Rezerve id listesi `pomodoro`, `formatters`, `clipboard-password`, `nuget-local`, `snapit`, `keep-awake`'tir; yerel Add plugin bu id'lerle ve native manifestle eklemeyi reddetmeye devam eder.
- [x] Mevcut manifest/ABI/süreç/local-kurulum testleri değişmeden geçer; Pomodoro manifesti kabul edilir.

**Doğrulama:**
- [x] `cargo test --manifest-path crates/warp-station-core/Cargo.toml`
- [x] `cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [x] `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`

**Bağımlılıklar:** Yok.

**Dosyalar:** `crates/warp-station-core/src/plugin/manifest.rs`, `packages.rs`, `mod.rs` (re-export gerekirse), aynı dosyalardaki testler.

**Tahmini kapsam:** M (3 dosya).

## Task 2: Core native ekran, effect ve protokol ekleri

**Description:** `NativeScreen`'e `header_actions` ve yeni blokları (`inputs`,
`choices`, `gallery`, `diagram`, `log`, `rows`), effect sözlüğüne `toast` ve
`hotkey`'yi ekle. `NativeActionValue::Text(String)` ve `invoke` için opsiyonel
`inputs` haritasını taşı; eski `NativeSession::invoke` imzasını koruyup yeni
`invoke_with_inputs` API'sini ekle.

**Kabul kriterleri:**
- [x] `NativeScreen` opsiyonel `header_actions` (varsayılan boş) kabul eder; öğeler `PluginAction` şemasındadır ve ortak etkileşim id alanında doğrulanır.
- [x] `inputs` (kind/rows/mask_toggle kuralları), `choices` (en fazla bir seçili), `gallery`/`diagram` (geometri, 64 rect sınırı), `log` (`lines`/`empty`), `rows` (id, action, buttons) blokları spec'e göre sıkı doğrulanır; bilinmeyen alan/tür, yinelenen/boş id, aralık dışı değer tüm ekranı reddeder.
- [x] `toast {message, kind?}` (`info`/`success`/`error`) ve `hotkey {action, enabled}` effect'leri doğrulanır; bilinmeyen effect tüm yanıtı reddeder.
- [x] `NativeActionValue::Text` JSON string olarak serileşir; `invoke` isteğine `inputs` haritası yalnızca boş değilse eklenir; `invoke` (eski imza) haritayı hiç göndermez, `invoke_with_inputs` gönderir.
- [x] Her yeni blok/effect ve `inputs` haritası için geçerli/geçersiz birim testleri vardır; mevcut ekran/protokol/oturum testleri yeşil kalır; ABI sürümü ve C export'ları değişmez.

**Doğrulama:**
- [x] `cargo test --manifest-path crates/warp-station-core/Cargo.toml`
- [x] `cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [x] `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`

**Bağımlılıklar:** Yok.

**Dosyalar:** `crates/warp-station-core/src/plugin/native/screen.rs`, `protocol.rs`, `session.rs`, `mod.rs` (re-export gerekirse), testler.

**Tahmini kapsam:** M–L (4 dosya).

## Task 3: Installer `platforms` desteği

**Description:** `warp-installer` manifest ayrıştırmasını `platforms` alanıyla
genişlet; hedef platformu desteklemeyen plugin'i build/publish/suite/kanal
akışında uygulamalardaki skip davranışı gibi atla; açık build'de net hata ver;
`packages` komutlarında platform uygunluğunu doğru raporla.

**Kabul kriterleri:**
- [x] Installer manifest ayrıştırması `surface` ve `platforms`'ı Station ile aynı kurallarla kabul eder; hedef platform listede değilse o platformun kütüphane anahtarı aranmaz.
- [x] `channel publish` (tam/target), `suite assemble` ve `build --changed` desteklenmeyen platformdaki plugin'i o platform için derlemez ve manifeste koymaz; `build --plugin <name>` açıkça istenince net hata döner.
- [x] `packages list/on` platformu desteklemeyen plugin'i uygun nedenle listeler/reddeder; Windows'ta `plugin:snapit` → `app:warp-snapit` bağımlılığı çözülür.
- [x] Fixture native plugin ile `platforms` build/publish/packages testleri eklenir; mevcut native/Pomodoro/süreç plugin testleri yeşil kalır.

**Doğrulama:**
- [x] `cargo test -p warp-installer`
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo fmt --all --check` (suites repo)

**Bağımlılıklar:** Yok.

**Dosyalar:** `../warp-suite/tools/warp-installer/src/engine/{plugins,config,build,package,channel,suite,install,cli}.rs` (gerekli olanlar), installer test/fixture'ları.

**Tahmini kapsam:** L (birkaç engine modülü; çoğu yapılandırma/test).

## Checkpoint A — Sözleşme temeli

- [x] Core ve Installer fmt/clippy/test yeşil.
- [x] Eski plugin/ekran/süreç plugin'i/Pomodoro testleri regresyonsuz.
- [x] Yeni blok/effect/manifest testleri kapsamı tamam.

## Phase 2 — Beş tool plugin crate'i

## Task 4: `plugins/formatters` crate'i

**Description:** Formatters aracını bağımsız bir native plugin crate'ine taşı:
Base64 encode/decode ve snake/Pascal dönüşümleri, çok satırlı giriş, mod
seçici, sonuç ve geçmiş, kopyalama; `plugin.json`, ABI export'ları ve ekran.

**Kabul kriterleri:**
- [x] `plugins/formatters` kendi `Cargo.toml`/`Cargo.lock`/`plugin.json` dosyalarıyla bağımsız pakettir; yalnız `serde`/`serde_json` + std kullanır, gpui/kit/host bağımlılığı yoktur; `id: "formatters"`, `surface: "tools"`, iki platform kütüphanesi (`lib/libformatters.so`, `lib/formatters.dll`), `abi_version: 1`, sürüm `1.0.0`.
- [x] Dört mod eski davranışıyla çalışır: bilinen Base64 vektörleri, `[Invalid Base64: <satır>]`, UTF-8 dışı baytlarda kayıp, satır başına dönüşüm/toplu sıra/boş satır atlama; geçmiş en yeni önce en çok 100, başarıda girdi temizlenir, hatada girdi/geçmiş korunur; mod değişimi veriyi silmez; orta kısaltma 48 karakter.
- [x] Ekran spec'teki blokları kullanır: `header_actions` (`run`, primary, her zaman tıklanabilir; boş girişte no-op), `choices` (dört mod, segmented), `inputs` (`text`, multiline, 6 satır, mono, placeholder), `log` (sonuç; boşken "Result appears here."), geçmiş varken `rows` (satır `history-use-<n>`, `history-copy-<n>` düğmesi) ve "Clear history" aksiyonu; tıklamalar/sonuçlar `invoke` ve `toast` effect'leriyle doğru döner.
- [x] Kopyalama Linux'ta `wl-copy`, Windows'ta ham pano yazımıyla yapılır; hata `toast` ile bildirilir; ABI export'ları (sürüm 1, `call`/`free`), hatalı istek/panic sınırı, init/ui/invoke/tick/shutdown yaşam döngüsü test edilir; testler gerçek `~/.warp` veya pano kullanmaz.

**Doğrulama:**
- [x] `cargo test --locked --manifest-path plugins/formatters/Cargo.toml`
- [x] `cargo clippy --locked --manifest-path plugins/formatters/Cargo.toml --all-targets -- -D warnings`
- [x] `cargo fmt --manifest-path plugins/formatters/Cargo.toml --check`

**Bağımlılıklar:** Task 2.

**Dosyalar:** `plugins/formatters/{Cargo.toml,Cargo.lock,plugin.json}`, `plugins/formatters/src/{lib,ffi,screen,format,history,clipboard}.rs` ve testler.

**Tahmini kapsam:** M–L (crate; config + ~5 kaynak/test).

## Task 5: `plugins/clipboard-password` crate'i

**Description:** Clipboard Password'u native plugin'e taşı: şifreli ayar
dosyası, maskeli giriş, Save/Copy/iki adımlı Clear, pano yazımı ve
`hotkey-copy` aksiyonu; `plugin.json` ve ABI export'ları.

**Kabul kriterleri:**
- [x] Crate bağımsızdır (gpui/kit/host yok); `plugin.json` `id: "clipboard-password"`, `surface: "tools"`, iki platform kütüphanesi (`lib/libclipboard_password.so`, `lib/clipboard_password.dll`), `abi_version: 1`, sürüm `1.0.0`.
- [x] Ayar dosyası `plugin-data/...` şeması `{"schema_version":1,"encoded_password": "<base64>"|null}` biçimindedir; düz metin diske yazılmaz/loglanmaz; bozuk veya farklı şemalı dosya "kayıtlı parola yok" sayılır; Base64 codec bilinen vektörleri geçer.
- [x] Ekran: `header_actions` `copy` (kayıtlı yoksa disabled), `inputs` password (`mask_toggle: true`, dinamik placeholder), `actions` `save` (her zaman tıklanabilir; boş tıkta status "Please enter a password") ve `clear-stored` (iki adımlı, kayıtlı yoksa disabled), `status`, sabit `markdown` açıklama. Metinler spec'teki gibidir ("Please enter a password", "Password saved successfully! Use Ctrl+Shift+V to paste it.", "Click Clear again to remove the stored password.", "Password cleared", "Password is stored.", "No password stored yet", "No password stored", "Password copied to clipboard").
- [x] Enter/Save güncel `inputs.password` değerini işler, başarıda alanı temizler, toast "Password saved" (success); Copy kayıtlı parolayı platform panosuna yazar (Linux `wl-copy`, Windows ham yazım; başarısızlık mesajı "Clipboard copy failed (wl-copy not installed)" vb.) ve toast gösterir; Clear ilk tıkta 4 sn'lik onay başlatır, ikinci tıkta siler, süre dolunca tick ile geri döner.
- [x] Init'te `hotkey {action: "hotkey-copy", enabled: true}` effect'i üretilir; `hotkey-copy` copy davranışıyla aynıdır. ABI/lifecycle/hata testleri vardır; pano yazımı enjekte edilebilir katmandadır, testler gerçek pano/`~/.warp` kullanmaz.

**Doğrulama:**
- [x] `cargo test --locked --manifest-path plugins/clipboard-password/Cargo.toml`
- [x] `cargo clippy --locked --manifest-path plugins/clipboard-password/Cargo.toml --all-targets -- -D warnings`
- [x] `cargo fmt --manifest-path plugins/clipboard-password/Cargo.toml --check`

**Bağımlılıklar:** Task 2.

**Dosyalar:** `plugins/clipboard-password/{Cargo.toml,Cargo.lock,plugin.json}`, `src/{lib,ffi,screen,settings,codec,clipboard,state}.rs` ve testler.

**Tahmini kapsam:** M–L.

## Task 6: `plugins/nuget-local` crate'i

**Description:** NuGet Package Manager sayfasını ve izleme motorunu native
plugin'e taşı: klasör ayarı, izleme worker'ı, `dotnet` çağrıları, paket
kopyalama/önbellek temizliği, sayaç, aktivite günlüğü ve ekran.

**Kabul kriterleri:**
- [x] Crate bağımsızdır; `plugin.json` `id: "nuget-local"`, `surface: "tools"`, iki platform kütüphanesi (`lib/libnuget_local.so`, `lib/nuget_local.dll`), `abi_version: 1`, sürüm `1.0.0`.
- [x] Ayar dosyası `{"schema_version":1,"watch_folder":null|"...","filter":"*.nupkg","file_copy_delay_ms":2000,"count_reset_interval_seconds":60}` şemasınındır; eksik/bozuk dosyada güvenli varsayılanlar kullanılır. İzleme durumu ve günlük kalıcı değildir.
- [x] İzleyici ayrı worker thread'de çalışır: geçerli klasör kontrolü, "▶ Watching '<klasör>' for new packages...", 1,5 sn poll, derinlik 10/`*.nupkg` taraması, global önbellek girdisini silme, sayaç penceresi, 2 sn gecikmeli 3 denemeli kopyalama, `⏹ Stopped watching.` ve spec'teki tüm log mesajları; `shutdown` izlemeyi durdurup thread'i toplar; `ui`/`invoke`/`tick` serileşik kalır.
- [x] `register` `dotnet nuget add source <copy-folder> --name nugets-local` çalıştırır ve eski mesajları üretir; `watch` ("Start Watch"/"Stop Watch") güncel `inputs.folder` metnini trim edip kalıcı ayara yazar, izleme sürüyorsa yeniden başlatır; `folder` Enter'ı aynı klasör uygulamasını yapar.
- [x] Ekran spec'teki gibidir: `header_actions` (`register` secondary, `watch` primary), `status`, klasör `inputs` + yardım satırı, Local/Global cache `metrics`'i ("Not resolved yet" dahil), "How it works" `section`, "Activity Log" `section` + "<n> refreshed" rozeti + `log` (boş mesajı dahil). Mesajlar ve sınırlar (200 satır) korunur.
- [x] `dotnet` ve dosya sistemi enjekte edilebilir katmanlarla test edilir; gerçek `dotnet`/`~/.warp` kullanılmaz; izleme/önbellek/kopyalama/sayaç davranışı geçici dizinlerle sınanır.

**Doğrulama:**
- [x] `cargo test --locked --manifest-path plugins/nuget-local/Cargo.toml`
- [x] `cargo clippy --locked --manifest-path plugins/nuget-local/Cargo.toml --all-targets -- -D warnings`
- [x] `cargo fmt --manifest-path plugins/nuget-local/Cargo.toml --check`

**Bağımlılıklar:** Task 2.

**Dosyalar:** `plugins/nuget-local/{Cargo.toml,Cargo.lock,plugin.json}`, `src/{lib,ffi,screen,settings,watch,dotnet,package}.rs` ve testler.

**Tahmini kapsam:** L (crate; motor modülleri).

## Task 7: `plugins/snapit` crate'i

**Description:** SnapIt kontrol sayfasını Windows-only native plugin'e taşı:
layout okuma, galeri/şema ekranı, motor süreci yönetimi, sürüm satırı ve
otomatik başlatma; `app:warp-snapit` bağımlılığı.

**Kabul kriterleri:**
- [x] Crate bağımsızdır; `plugin.json` `id: "snapit"`, `surface: "tools"`, `platforms: ["windows"]`, `requires: ["app:warp-snapit"]`, yalnız `lib/snapit.dll`, `abi_version: 1`, sürüm `1.0.0`.
- [x] Layout ayrıştırma eski kuralları korur (boyut/çizgi biçimi, bozuk satır atlama, `.json` filtresi, ada göre sıralama); `init` ve her `ui`'de `~/.warp/snapit/layouts` yeniden okunur, seçim sınırlar içine kıstırılır; bu davranış geçici klasör testleriyle sınanır.
- [x] Ayar dosyası `{"schema_version":1,"auto_start":false}` şemasındadır; `auto_start` açıkken `init` motoru başlatır; switch ile aç/kapa kalıcı olur.
- [x] Motor yolu `~/.warp/apps.json` (`schema_version: 1`, `apps["warp-snapit"]`, çalıştırılabilir dosya doğrulaması) üzerinden çözülür; start `warp-snapit --parent <station pid>` olarak konsol gizli başlar, `Child` tutulur, canlılık yoklanır, Stop ve `shutdown` child'ı durdurur; hata mesajları eski metinlerdir ("warp-snapit is not registered; ...", "could not start SnapIt: ..."). Sürüm satırı `--version` ilk satırından `version/commit/channel` çıkarılarak "SnapIt <version> (<commit>) · <channel> · GPL-3.0" ya da "SnapIt · the engine is not installed · GPL-3.0" üretilir.
- [x] Ekran: `header_actions` `toggle` ("Start SnapIt"/"Stop SnapIt"), `status` ("Running"/"Stopped"), `gallery` (layout'lar figure+seçim), `diagram` (seçili önizleme), `markdown` (alt açıklama/sürüm satırı), `switches` ("Start SnapIt automatically", id `auto-start`), boş layout mesajı; seçim tıklaması doğru `invoke`'u gönderir. Motor/süreç katmanı enjekte edilebilir; Linux'ta derleme/test cfg stub ile geçer.

**Doğrulama:**
- [x] `cargo test --locked --manifest-path plugins/snapit/Cargo.toml`
- [x] `cargo clippy --locked --manifest-path plugins/snapit/Cargo.toml --all-targets -- -D warnings`
- [x] `cargo fmt --manifest-path plugins/snapit/Cargo.toml --check`

**Bağımlılıklar:** Task 2.

**Dosyalar:** `plugins/snapit/{Cargo.toml,Cargo.lock,plugin.json}`, `src/{lib,ffi,screen,settings,layouts,engine,version,registry}.rs` ve testler.

**Tahmini kapsam:** M–L.

## Task 8: `plugins/keep-awake` crate'i

**Description:** Keep Awake'i Windows-only native plugin'e taşı: kalıcı durum,
`SetThreadExecutionState` çağrısını yaşayan bir thread'de uygulama, aç/kapa
ekranı ve hata mesajları.

**Kabul kriterleri:**
- [x] Crate bağımsızdır; `plugin.json` `id: "keep-awake"`, `surface: "tools"`, `platforms: ["windows"]`, yalnız `lib/keep_awake.dll`, `abi_version: 1`, sürüm `1.0.0`.
- [x] Ayar dosyası `{"schema_version":1,"enabled":false}` şemasındadır; `init` açıksa durumu yeniden uygular; toggle ayarı yazar ve platform çağrısını uygular; `shutdown`/kapanma uyanıklığı bırakır.
- [x] Windows'ta `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)`/`ES_CONTINUOUS` uzun ömürlü tutulan thread'de çağrılır, başarısızlıkta "SetThreadExecutionState failed" hatası döner; diğer platformlarda cfg stub "Keep Awake is Windows-only" davranışı verir ve crate testleri her platformda derlenir.
- [x] Ekran: `status` ("On"/"Off" + "Holds the system and the display awake") ve `header_actions` `toggle` ("Let it sleep"/"Keep awake"); hata durumu kullanıcıya döner. Platform backend'i enjekte edilebilir; testler gerçek OS çağrısı yapmaz.

**Doğrulama:**
- [x] `cargo test --locked --manifest-path plugins/keep-awake/Cargo.toml`
- [x] `cargo clippy --locked --manifest-path plugins/keep-awake/Cargo.toml --all-targets -- -D warnings`
- [x] `cargo fmt --manifest-path plugins/keep-awake/Cargo.toml --check`

**Bağımlılıklar:** Task 2.

**Dosyalar:** `plugins/keep-awake/{Cargo.toml,Cargo.lock,plugin.json}`, `src/{lib,ffi,screen,settings,awake}.rs` ve testler.

**Tahmini kapsam:** S–M.

## Checkpoint B — Beş plugin crate'i

- [x] Beş crate'in `cargo test --locked --manifest-path plugins/<id>/Cargo.toml`, clippy ve fmt'si yeşil.
- [x] Manifest JSON'ları geçerli; id/kütüphane yolu/platform/`requires` spec tablosuyla uyuşuyor; hiçbir crate gpui/kit/host binary bağımlılığı taşımıyor.
- [x] Testler gerçek `~/.warp`, pano, ağ veya `dotnet` çağırmıyor.

## Phase 3 — Suite wiring, renderer ve Tools geçişi

## Task 9: `suite.toml` girdileri ve paketleme smoke'u

**Description:** `../warp-suite/suite.toml`'a beş `[plugins.<id>]` girdisini
ekle (`app = "warp-station"`, `path = "plugins/<id>"`, manifestle aynı
`requires`) ve Installer'ın paketleri app checkout'undan derleyip
paketlediğini smoke et.

**Kabul kriterleri:**
- [x] `[plugins.formatters]`, `[plugins.clipboard-password]`, `[plugins.nuget-local]`, `[plugins.snapit]`, `[plugins.keep-awake]` girdileri doğru `app`/`path`/`requires` değerleriyle eklenir; `suite.toml` yorumları güncellenir.
- [x] `warp-installer build --plugin <id>` beş paket için (Windows'ta beşi, Linux'ta üçü) payload'ı yalnız `plugin.json` + geçerli platform kütüphanesi olacak şekilde üretir; platform-dışı olanda net hata döner.
- [x] Yerel kanal/suite paketleme ve `packages list` akışı beş paketi (platforma göre) görür; `plugin:snapit` `app:warp-snapit` bağımlılığıyla birlikte kurulabilir.
- [x] Installer testleri bu girdiler için regresyona uğramaz; `suite.toml` doğrulaması/parse testi geçer.

**Doğrulama:**
- [x] `cargo test -p warp-installer`
- [x] `cargo build -p warp-installer`
- [x] `../warp-suite` içinden `warp-installer build --plugin formatters` (Linux'ta `--plugin clipboard-password`, `--plugin nuget-local` dahil; Windows'ta beşi)
- [x] `../warp-suite` içinden `warp-installer channel publish local-dev --local --plugin formatters` (veya eşdeğer yerel smoke)

**Bağımlılıklar:** Task 1, Task 3, Task 4–8.

**Dosyalar:** `../warp-suite/suite.toml`, gerekirse `../warp-suite/tools/warp-installer` test/yardımcıları.

**Tahmini kapsam:** S (1 dosya + smoke).

## Task 10: Station native renderer ve `inputs` akışı

**Description:** `NativePluginPage`'i yeni bloklarla genişlet: `header_actions`,
`inputs` (metin/çok satırlı/gizli + mask toggle + placeholder + satır sayısı),
`choices`, `gallery`, `diagram`, `log`, `rows`. Metin alanlarının düzenleme/
eşitleme durumunu sayısal `fields` kurallarına paralel kur; her `invoke`'da
güncel input metinlerinden `inputs` haritası derleyip store/session'a taşı.

**Kabul kriterleri:**
- [x] `header_actions` sayfa başlığında (busy göstergesiyle) çizilir; `inputs` türleri placeholder/satır/mono/mask toggle ile çizilir; `choices` segmented/list; `gallery` oran koruyan küçük figür + seçim vurgusu; `diagram` oran koruyan büyük önizleme; `log` monospace kaydırmalı kutu + boş mesajı; `rows` başlık/alt başlık/rozet/ton/seçim + sağdaki butonlar.
- [x] Input eşitlemesi: odaklı/değiştirilmiş alan arka plan tick'iyle ezilmez; Enter gönderir (multiline'da Shift+Enter satır sonu), blur geri döndürür (invoke yok), busy tüm kontrolleri kapatır, dönen `value` alana uygulanır (Run sonrası temizleme dahil) ama kullanıcı yeniden yazmaya başladıysa korunur.
- [x] Ekranda `inputs` varsa her aksiyon `invoke`'una tüm input alanlarının güncel metni `inputs` haritası olarak eklenir; `inputs` olmayan ekranlarda/plugin'lerde harita hiç gönderilmez; eski `invoke`/`actions`/`list`/`fields`/`switches` davranışı ve Pomodoro sayfası değişmez.
- [x] Store/session yolu `inputs`'ı UI thread'i dışında taşır; geçersiz değer tipleri reddedilir; input commit/sync/harita birim testleri eklenir; mevcut `plugin_probe`/`pomodoro_probe` testleri yeşil kalır.

**Doğrulama:**
- [x] `cargo test --locked --test plugin_probe --test pomodoro_probe`
- [x] `cargo test --locked`
- [x] `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo fmt --all --check`

**Bağımlılıklar:** Task 2.

**Dosyalar:** `src/ui/plugins.rs`, `src/store/plugins.rs`, gerekirse `crates/warp-station-core/src/plugin/native/session.rs`/`protocol.rs` (T2'de eklenen API'nin kullanımı) ve testler.

**Tahmini kapsam:** L (2–3 dosya + testler).

## Task 11: Tools kabuğu ve UI geçişi

**Description:** Tools bölümünü plugin kabuğuna çevir: etkin `surface:
"tools"` plugin'lerini eski birinci taraf sırasıyla listele, seçilenin generic
plugin sayfasını `tool-page` içinde çiz, seçim/fallback/sayfa önbelleği/`ui`
isteği/boş durum ve `WARP_STATION_TOOLS_OPEN` eşlemesini ekle. Eski beş
yerleşik sayfayı, `Tool` enum'u/alanlarını ve Settings'teki iki eski satırı
kaldır.

**Kabul kriterleri:**
- [x] Tools sol listesi etkin tool-surface plugin'leridir: birinci taraf sırası Formatters, Clipboard Password, NuGet Package Manager, SnapIt, Keep Awake; ardından diğerleri kanonik paket id sırasıyla. Satır ad + açıklama gösterir; selector `tool-<plugin-id>`, seçili vurgusu ve `tool-page` detay kabı korunur.
- [x] İlk açılışta ilk etkin araç seçilir; seçim Tools içinde korunur; seçili plugin devre dışı/kaldırılmış/bloke olunca ilk etkine düşer; hiç araç yoksa liste "No tools enabled" ve detay boş durum metnini gösterir.
- [x] Detay seçili plugin'in sayfasıdır (native için `NativePluginPage`, süreç için `PluginPage`); sayfa entity'leri plugin başına önbellekte tutulur (gönderilmemiş alan/kaydırma korunur), pasifleşen plugin'in entity'si düşürülür; seçimde native plugin için `ui` istenir; sayfa sadece Tools bölümü seçili + pencere etkin/görünürken yerel poll sürer.
- [x] `WARP_STATION_TOOLS_OPEN` eski değerleri (`formatters`, `nuget`, `clipboard`, `snapit`, `keep-awake`) yeni plugin id'lerine eşlenir; hedef etkin değilse ilk etkine düşülür; rail `rail-tools` girişi ve `Section::Tools` davranışı korunur; tool plugin'leri rail'de görünmez.
- [x] `src/ui/{formatters,clipboard_password,nuget,windows_tools}.rs` kaldırılır; `MainWindow`'dan `Tool` enum'u, eski page/drawer alanları ve import'ları gider; Settings'ten "Enable Clipboard Password" (Station tools topic) ve Suite apps "Start SnapIt automatically" satırları kaldırılır; Suite apps Notes satırı ve Pomodoro davranışı değişmez.
- [x] Silinen UI testleri (tools_probe'daki eski entity testleri) derlenebilir hale getirilir (kapsam T15'te yeni probe'larla gelir); `settings_probe` kaldırılan satırlar için güncellenir; design-token probe'ları geçer.

**Doğrulama:**
- [x] `cargo check --locked --all-targets`
- [x] `cargo test --locked --test settings_probe --test family_shapes_probe --test theme_probe --test palette_probe`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo fmt --all --check`

**Bağımlılıklar:** Task 1, Task 4–8, Task 10.

**Dosyalar:** `src/ui/window.rs`, `src/ui/mod.rs`, `src/ui/settings.rs`, `src/ui/plugins.rs` (gerekirse), silinecek `src/ui/{formatters,clipboard_password,nuget,windows_tools}.rs`, `tests/tools_probe.rs`, `tests/settings_probe.rs`.

**Tahmini kapsam:** L (geçiş; çoğu silme).

## Task 12: `toast` ve `hotkey` effect'leri, kısayol yaşam döngüsü

**Description:** Native effect uygulamasına `toast` ve `hotkey`'yi ekle.
`toast` actor'dan Store'un notice kuyruğuna güvenli biçimde aksın. `hotkey`
kollamasını tek sahipli, oturuma bağlı bir durum olarak yönet; Ctrl+Shift+V
tetiğini (Linux Hyprland bind + `--copy-clipboard-password` socket ping'i,
Windows `RegisterHotKey`) kollanan plugin aksiyonunun `invoke`'una yönlendir.
Eski ayar tabanlı kısayol kaydı/kopya yolunu bu yeni yolla değiştir.

**Kabul kriterleri:**
- [x] `toast` effect'i mesaj ve türe (`info`/`success`/`error`) göre uygulama içi toast gösterir (eski `store.notify` konumu/kalıcılığı); sayfa seçili değilken de görünür; masaüstü bildirimi üretmez; yanıt tekrar okunduğunda ikinci kez uygulanmaz.
- [x] `hotkey` kollama: aynı anda tek sahip; ikinci kollama reddedilir ve host hata toast'ı gösterir; `enabled: false` bırakır; kayıt başarısızlığı hata toast'ı verir; plugin oturumu bitince (disable/kaldırma/çökme/çıkış) kollama otomatik kalkar.
- [x] Tetik: Linux'ta `warp-station --copy-clipboard-password` erken (logging/GPUI öncesi) çalışıp çalışan örneğin UNIX soketine ping atar; Windows'ta `RegisterHotKey`; tetik çalışan Station'da tek sıralı invoke kuyruğundan plugin aksiyonuna gider, dönen ekran/effect'ler (toast) uygulanır; host parolayı doğrudan okumaz/kopyalamaz.
- [x] Eski `setup_clipboard_hotkey`/ayar tabanlı kayıt ve `ClipboardHotkey` kopya yolu kaldırılır; kayıt/biçim/soket yolu korunur; fixture plugin ile (toast, kollama çakışması, tetik→aksiyon→toast, disable'da çözme) birim/probe kapsamı eklenir.

**Doğrulama:**
- [x] `cargo test --locked`
- [x] `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo fmt --all --check`

**Bağımlılıklar:** Task 2, Task 11.

**Dosyalar:** `src/store/plugins.rs`, `src/store/mod.rs`, `src/notices.rs` (gerekirse), `src/net.rs`, `crates/warp-station-core/src/hotkey.rs`, testler.

**Tahmini kapsam:** L.

## Task 13: Eski backend temizliği

**Description:** Host'ta kalan eski araç altyapısını kaldır:
`warp-station-core::{nuget,keepawake,snapit}` modülleri, Store'un NuGet
snapshot'ı/metotları, net thread'in NuGet servisi/komutları/olayları ve
`main.rs`'in SnapIt/Keep Awake açılış blokları.

**Kabul kriterleri:**
- [x] `crates/warp-station-core/src/{nuget,keepawake,snapit}.rs` ve `lib.rs` mod bildirimleri kaldırılır; repoda bu modüllere/`NugetService`/`keepawake`/`snapit::start` çağrısına kalan referans yoktur.
- [x] Store'dan `nuget` alanı, `NugetSnapshot` yolu, `start_nuget`/`stop_nuget`/`register_nuget_source`/`set_nuget_folder` ve ilgili net olay işleyicileri; net'ten `NetCommand::Nuget*`, `UiEvent::Nuget`, NuGet service kurulumu ve async kanalları kaldırılır.
- [x] `main.rs`'ten SnapIt/Keep Awake açılış blokları kaldırılır; eski `keep_awake`/`snapit` ayar okumaları kalmaz.
- [x] Kalan testler bu API'ler için güncellenir/silinir; proje tüm hedeflerle derlenir; Pomodoro, süreç plugin'i ve plugin probe'ları yeşil kalır.

**Doğrulama:**
- [x] `cargo check --locked --all-targets`
- [x] `cargo test --locked`
- [x] `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo fmt --all --check`

**Bağımlılıklar:** Task 11, Task 12.

**Dosyalar:** `crates/warp-station-core/src/{lib.rs,nuget.rs,keepawake.rs,snapit.rs}`, `src/store/mod.rs`, `src/net.rs`, `src/main.rs`, ilgili testler.

**Tahmini kapsam:** L (ağırlıklı silme).

## Task 14: Station ayarları — legacy bölümler, varsayılanlar ve tohumlama

**Description:** `nuget_local`, `clipboard_password`, `snapit`, `keep_awake`
bölümlerini `pomodoro` gibi opsiyonel legacy alanlara çevir; `enabled_preference`
için beş tool id'sine varsayılan etkin + eski etkinleştirme fallback'i kur; ilk
etkinleşmede eski veriyi plugin ayar dosyasına tek seferlik atomik tohumla ve
tükettiği veri alanlarını temizle.

**Kabul kriterleri:**
- [x] Dört bölüm `Option<T>` + `skip_serializing_if = "Option::is_none"` olur: temiz dosyaya yazılmaz, mevcut dosyada kalır, içindeki bilinmeyen alanlar korunur; dosyada bulunan eski etkinleştirme bool'ları (`enable_clipboard_password`, `enable_nuget`) fallback olarak okunur.
- [x] `enabled_preference`: açık `plugins.enabled.<id>` kazanır; yoksa eski bölüm mevcutsa ilgili bool; o da yoksa beş tool id'si (`formatters`, `clipboard-password`, `nuget-local`, `snapit`, `keep-awake`) için etkin. Pomodoro ve süreç plugin'i kuralları değişmez.
- [x] Tohumlama: tool plugin'i ilk kez etkinleşirken `plugin-data/<id>/settings.json` yoksa spec tablosundaki değerlerden (`encrypted_password`; `watch_folder`/filtre/gecikmeler; `snapit.auto_start`; `keep_awake.enabled`) atomik yazılır; başarıda tüketilen veri alanları Station ayarından temizlenir, etkinleştirme bool'ları kalır; dosya varsa tohumlama yapılmaz; yazma başarısızsa eski alanlar korunur ve plugin varsayılanlarla açılır; sonraki denemede dosya yoksa yeniden denenir.
- [x] Testler: temiz dosyada beşi etkin; eski dosyada `clipboard_password...false` → kapalı, `nuget...false` → kapalı; açık `plugins.enabled` fallback'i ezer; tohumlama içeriği şema-doğru, idempotent, eski parola düz metin değil; başarısızlık yolu; temiz dosyaya legacy bölüm yazılmaması; Pomodoro legacy testleri yeşil.
- [x] Seeding/preference `src/store/plugins.rs` içinde açık yardımcılarla yazılır ve `warp-station-core` ayar birim testleriyle desteklenir.

**Doğrulama:**
- [x] `cargo test --manifest-path crates/warp-station-core/Cargo.toml`
- [x] `cargo test --locked`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo fmt --all --check`

**Bağımlılıklar:** Task 1, Task 11, Task 13.

**Dosyalar:** `crates/warp-station-core/src/settings.rs`, `src/store/plugins.rs`, ilgili testler.

**Tahmini kapsam:** L.

## Checkpoint C — Suite ve renderer (T9–T10)

- [x] Beş paket Installer ile derlenip kurulabiliyor (platforma göre); `suite.toml` doğrulaması geçiyor.
- [x] Fixture tool plugin'i native renderer'da yeni bloklarla çiziliyor ve etkileşiyor; `inputs` haritası eski plugin'lere gitmiyor.

## Checkpoint D — Tools geçişi (T11–T14)

- [x] Beş gerçek araç Tools içinde eski davranışlarıyla çalışıyor; `toast` ve kısayol akışı çalışıyor.
- [x] Eski yerleşik sayfalar, Settings satırları ve backend modülleri kalmadı.
- [x] Taze dosyada beş araç etkin; eski dosyada fallback ve tohumlama testleri yeşil; `cargo test --locked` + clippy yeşil.

## Phase 4 — Sağlamlaştırma, dokümantasyon, kapanış

## Task 15: Probe'ların güncellenmesi ve genişletilmesi

**Description:** `tools_probe`, `settings_probe`, `plugin_probe` ve fixture'ları
yeni Tools kabuğu, yeni blok/effect'ler, kısayol, tohumlama/fallback ve beş
araç akışı için güncelle/genişlet; silinen eski testlerin kapsamını taşı.

**Kabul kriterleri:**
- [x] `tools_probe`: Tools kabuğu (sıra, seçim, fallback, boş durum, selector'lar, `WARP_STATION_TOOLS_OPEN` eşlemesi, sayfa önbelleğinin düzenleme/kaydırmayı koruması) scratch paketli fixture tool plugin'leriyle doğrulanır.
- [x] `plugin_probe`: `header_actions`, `inputs` (yazma/Enter/Shift+Enter/blur/busy/tick), `choices`, `gallery`/`diagram`, `log`, `rows`; `inputs` haritasının güncel metinle gitmesi; `toast` ve `hotkey` (kollama, çakışma, tetik, disable'da çözme) akışları headless doğrulanır; Pomodoro ve süreç plugin'i regresyon probe'ları değişmeden geçer.
- [x] `settings_probe`: kaldırılan iki satır yok; Plugins beş tool plugin'ini listeler/aktifleştirir; eski ayar fallback'i ve tohumlamanın kullanıcıya görünen sonucu (etkin/kapalı, hata satırları) doğrulanır.
- [x] Beş aracın uçtan uca davranışı scratch ortamda kapsanır (Formatters mod/geçmiş/kopya; Clipboard Password kaydet/clear/kopya/kısayol; NuGet sahte klasörle izleme/günlük — gerçek `dotnet`/ağ yok; SnapIt sahte layoutlarla önizleme/seçim, Windows'ta motor; Keep Awake Windows'ta). Uygun bir probe en az bir gerçek plugin kütüphanesini (ör. `plugins/formatters`) scratch paketten yükler.
- [x] Silinen eski testlerin yerine eşdeğer/yeni kapsam gelir; test sayısı azalmaz, atlanan test yoktur; testler gerçek `~/.warp`/ağ/pano kullanmaz; design-token probe'ları (`theme_probe`, `family_shapes_probe`, `palette_probe`) yeşildir.

**Doğrulama:**
- [x] `cargo test --locked --test tools_probe --test plugin_probe --test settings_probe`
- [x] `cargo test --locked --test theme_probe --test family_shapes_probe --test palette_probe -- --test-threads=1`
- [x] `cargo test --locked`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo fmt --all --check`

**Bağımlılıklar:** Task 11, Task 12, Task 13, Task 14.

**Dosyalar:** `tests/tools_probe.rs`, `tests/plugin_probe.rs`, `tests/settings_probe.rs`, `tests/fixtures/**`.

**Tahmini kapsam:** L (probe kapsamı).

## Task 16: Dokümanlar ve spec durumu

**Description:** README, `docs/plugins.md`, suite ayar şeması/delivery
dokümanları ve Installer README'sini yeni tool plugin'leri, manifest
alanları, blok/effect'ler, Tools kabuğu ve legacy ayar/tohumlama davranışıyla
güncelle; spec'i uygulama durumuna getir.

**Kabul kriterleri:**
- [x] `README.md`: beş tool plugin'i, Tools'un plugin listesi olması, kurulum/etkinleştirme varsayılanı, eski ayar fallback'i/tohumlama, kaldırılan Settings satırları, güncel dosya yolları.
- [x] `docs/plugins.md`: manifest `surface`/`platforms`, rezerve id'ler, `header_actions` + yeni bloklar, `toast`/`hotkey` effect'leri, `invoke` `inputs` haritası, tool plugin paketleri ve sayfa davranışı; örnekler gerçek çıktıdan.
- [x] `../warp-suite/docs/agents/settings-schema.md` ve `delivery.md` + `tools/warp-installer/README.md`: legacy bölümlerin durumu, plugin ayar dosyaları, `platforms` ve tool plugin paketleme/smoke komutları.
- [x] `SPEC-tools-plugins.md` durumu `uygulama tamamlandı` olur (ve `spec/capability-map-tools-plugins.md` uygulama durumu); `SPEC.md`'nin ilgili maddelerine delta referansı düşülür. Eski davranışı anlatan güncel olmayan ifadeler (ör. "Enable Clipboard Password", "Start SnapIt automatically", "SnapIt Tools'ta kalır") güncel dokümanlarda kalmaz.

**Doğrulama:**
- [x] Dokümanlarda `rg` ile eski satır/davranış referansları taranır; kalanlar yalnızca tarihsel spec/bölümlerdedir.
- [x] `python3 scripts/version.py check` ve `../warp-suite` `python3 scripts/meta/version.py check` (doküman değişiklikleri sürümü kırmaz).

**Bağımlılıklar:** Task 9, Task 11, Task 12, Task 13, Task 14.

**Dosyalar:** `README.md`, `docs/plugins.md`, `../warp-suite/docs/agents/settings-schema.md`, `../warp-suite/docs/agents/delivery.md`, `../warp-suite/tools/warp-installer/README.md`, `SPEC-tools-plugins.md`, `SPEC.md`, `spec/capability-map-tools-plugins.md`.

**Tahmini kapsam:** M–L (dokümantasyon).

## Task 17: Final doğrulama ve kapanış

**Description:** Spec'in başarı kriterlerini madde madde işaretle; iki repoda
tüm kalite kapılarını çalıştır; diff'i ve dokümanları incele; plan/todo
durumunu kapat.

**Kabul kriterleri:**
- [x] Spec Success Criteria listesinin tüm maddeleri kanıtla doğrulanmıştır.
- [x] Station: `cargo build --locked`, `cargo test --locked`, core testleri, beş plugin crate testleri, fmt/clippy (app/core/plugins), design-token probe'ları, `python3 scripts/version.py check` yeşil.
- [x] Suite: `cargo test -p warp-installer`, `cargo test -p warpui-kit-platform`, clippy, fmt, `cargo build -p warp-installer`, `python3 scripts/meta/version.py check` ve plugin build/publish/`packages` smoke'u (platforma göre) yeşil.
- [x] Windows'a özgü SnapIt/Keep Awake/Engine smoke'u (mümkünse Windows ortamında) kayıt altına alınır; Linux'ta derlenemeyen kısımlar cfg stub testleriyle kanıtlanır.
- [x] Diff incelemesi: istenmeyen dosya/artefakt yok, eski araç kodu kalıntısı yok, test sayısı azalmamış, yeni bastırma/stub yok.
- [x] `tasks/todo.md` tüm kutular işaretli, `tasks/plan.md` ve spec durumu güncel.

**Doğrulama:**
- [x] Yukarıdaki komutların tamamı (çıktıları özetleyerek).
- [x] `git diff --stat` ve `rg` ile kalıntı/selector/doküman kontrolü.

**Bağımlılıklar:** Task 1–16.

**Dosyalar:** `tasks/plan.md`, `tasks/todo.md`, `SPEC-tools-plugins.md` (durum), gerekirse küçük düzeltmeler.

**Tahmini kapsam:** M (doğrulama ve kapanış).

## Checkpoint E — Kapanış

- [x] Tüm görev kutuları işaretli; tüm kapılar yeşil; spec ve capability map uygulama durumunda.
- [x] Kullanıcıya özet ve kanıt sunulur.

## Kapanış notları (2026-12-27)

- Station: `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings`,
  `cargo build --locked`, `cargo test --locked` (49 test oturumu, tamamı yeşil),
  core testleri (10 test oturumu), beş plugin crate'i (formatters 48,
  clipboard-password 39, nuget-local 56, snapit 59, keep-awake 29; clippy/fmt
  temiz), design-token probe'ları (`--test-threads=1`), `python3 scripts/version.py check`.
- Suite: `cargo test -p warp-installer` (44+49+13), `cargo test -p warpui-kit-platform`
  (153 + 2), `cargo clippy -p warp-installer --all-targets -D warnings`,
  `cargo fmt -p warp-installer -- --check`, `cargo build -p warp-installer`,
  `python3 scripts/meta/version.py check`. Suite genel `cargo fmt --all -- --check`
  yalnızca bu değişiklik dışı `../warp-flow` dosyalarındaki mevcut diff'i raporlar.
- Installer smoke (Linux): `build --allow-dirty --plugin formatters|clipboard-password|nuget-local`
  üç paketi de üretip arşivledi; `snapit` ve `keep-awake` açık seçimde
  `not available on linux-x64 (platforms: windows)` ile başarısız oldu. Çalışma
  ağacı commit edilmediği için build'ler `git add -N` + `--allow-dirty` ile
  çalıştırıldı, ardından index geri alındı; gerçek bir referans build'i commit
  gerektirir.
- Windows: app/core/all-targets `x86_64-pc-windows-gnu` check, `plugins/snapit`
  ve `plugins/keep-awake` Windows check geçti. Bu ortamda Windows çalışma zamanı
  smoke'u (gerçek SnapIt motoru/Keep Awake çağrısı) çalıştırılamadı; plugin
  crate'lerindeki enjekte edilebilir motor/FFI testleri ve cfg ayrımları kapsar.
- Diff kontrolü: eski `Tool` enum'u, `src/ui/{formatters,clipboard_password,nuget,windows_tools}.rs`,
  NuGet servisi, eski hotkey kopya yolu, Station tools ayar satırları ve eski
  `warp_station_core::{nuget,keepawake,snapit}` modülleri kaldırıldı; yeni
  bastırma/stub yok, test sayısı azalmadı (tools_probe 9, plugin_probe 57,
  settings_probe 28).

## UI doğrulama notu (2026-12-28)

- Canlı UI testinde bulunan ve düzeltilen sorunlar: `rail_plugins` `surface: "tools"`
  filtresini atladığı için araç plugin'leri rail'de görünüyordu; Formatters
  `Run` ve Clipboard Password `Save Password` plugin ekranında input metnine
  bağlı `disabled` olduğundan yazarken tıklanamıyordu (butonlar artık her zaman
  tıklanır, boş aksiyon no-op/uyarı verir); NuGet "Watch directory" alanı
  etiketli input satırında daralıp küçücük bir kutuya dönüşüyordu (etiket üstte,
  alan tam genişlikte); araç sayfaları eski `READING_WIDTH` sütununa alındı ve
  bölüm/başlık aralıkları sıkılaştırıldı; araç sayfalarındaki düz metin
  markdown blokları (Recent, Password yardımı, watch ipucu) meta/dim tona
  çekildi; satır içindeki `copy` butonu tıklaması satırın kendi aksiyonunu da
  tetikliyordu (`stop_propagation`); araç değiştirmek gönderilmemiş input
  taslağını sıfırlıyordu (blur revert artık sayfa içi jest bitince uygulanıyor,
  tool/bolum değişiminde taslak korunuyor); Clipboard Password alanı eski
  sayfadaki gibi "Password" etiketi kazandı.
- Probe kapsamı: rail'de tool plugin'i olmaması, sayfa önbelleğinin taslağı
  koruması, okuma genişliği, Run/Save/Start Watch'ın Enter olmadan güncel
  input'la çalışması, history copy'nin satır aksiyonunu tetiklememesi, Clear
  history ve Register source akışları eklendi (`tools_probe` 9 test).
- Canlı doğrulama: Linux'ta Formatters (Run, mod, Enter, geçmiş kullanma,
  temizleme), Clipboard Password (kaydetme, alan etiketi, durum), NuGet
  (izleme başlatma/durdurma, gerçek klasör ve dotnet global cache, aktivite
  günlüğü) çalıştırıldı; kullanıcı verisi test öncesi yedeklenip geri
  yüklendi. Windows'a özgü SnapIt/Keep Awake sayfaları bu ortamda canlı
  çalıştırılamadı; probe'lar ve çapraz derleme kapsar.
