# Task List: Station Plugin Desteği — V1

Source spec: [SPEC.md](../SPEC.md)
Plan: [tasks/plan.md](plan.md)
Durum: plan onaylandı; uygulama devam ediyor.

## Phase 1 — Headless foundation and process runtime

## Task 1: Define the plugin manifest and declarative view contracts

**Description:** Introduce the gpui-free `plugin` module in `warp-station-core` with
typed `plugin.json` parsing/validation and the declarative view model. This is the
contract every later task builds on; it does not install packages, spawn processes
or draw UI.

**Acceptance criteria:**
- [x] `plugin.json` kabulü: `schema_version` yalnızca `1`; id küçük harf slug, en fazla 40 karakter ve `pomodoro` ayrılmış; ad/sürüm boş olamaz; açıklama opsiyonel; bilinmeyen manifest alanları yok sayılır.
- [x] Platform çalıştırılabilir dosyası: `executable` nesnesinde geçerli platform anahtarı zorunlu; yol göreli, paket kökü içinde, dosya mevcut ve Unix'te çalıştırılabilir; mutlak yol/`..`/eksik dosya açık hatayla reddedilir.
- [x] Görünüm sözleşmesi: `PluginView` / `PluginBlock` (`markdown`, `list`, `status`, `actions`) ve alan/enum kuralları; bilinmeyen blok türü veya eksik zorunlu alan tüm yanıtı reddeder; panik yok.
- [x] Sözleşme testleri geçerli/geçersiz manifest ve görünüm örneklerini kapsar; `warp-station-core` gpui'ye bağımlı olmaz.

**Verification:**
- [x] `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml plugin`
- [x] `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`
- [x] `cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [x] Manual check: geçerli ve geçersiz örnek manifest/görünüm hatalarının kullanıcıya anlaşılır metinle döndüğünü gözden geçir.

**Dependencies:** None.

**Files likely touched:**
- `crates/warp-station-core/src/plugin/mod.rs` (new module + public API)
- `crates/warp-station-core/src/plugin/manifest.rs` (new)
- `crates/warp-station-core/src/plugin/ui.rs` (new)
- `crates/warp-station-core/src/lib.rs` (`pub mod plugin;`)
- `crates/warp-station-core/tests/plugin_contract.rs` (new, 15 sözleşme testi)

**Estimated scope:** Medium (5 files)

## Task 2: Install local plugin packages and persist the plugin registry

**Description:** Add the headless registry around the Task 1 contract: copy a
validated package into `~/.warp/station/plugins/<id>/`, record installed/enabled
state in the new `plugins` settings section, remove third-party copies, and expose
catalog plus enabled-state rules (including the first-party registration type). No
process spawn and no UI in this task.

**Acceptance criteria:**
- [ ] `AppSettings` yeni `plugins` bölümü: `installed` sıralı id listesi, `enabled` id→bool haritası; eksik bölüm güvenli varsayılanlarla okunur; mevcut ayar servisi bilinmeyen anahtarları koruyarak yazar.
- [ ] Geçerli paket eklenince doğrulanır, geçici hedefe kopyalanır ve `plugins/<id>/` altına taşınır; `installed` sonuna eklenir, `enabled[id]=true` olur, kaynak klasör değişmez, süreç başlamaz.
- [ ] Eksik/bozuk manifest, çakışan/ayrılmış id veya kopyalama hatası açık hatayla reddedilir; geride dosya/ayar değişikliği kalmaz. Kaldırma yalnızca üçüncü taraf için Station kopyasını ve kayıtları siler, kaynak ve `plugin-data/<id>/` korunur.
- [ ] Katalog kurulu sırayı ve birinci taraf kayıtları (metadata, varsayılan etkinlik, eski ayar geri dönüş kancası) taşır; bozuk kurulu paket diğerlerini düşürmeden hata olarak raporlanır; `plugin-data`/paket yolları için yardımcılar hazırdır.
- [ ] Birim testleri scratch kök ve `SettingsService::at` kullanır; core crate gpui'siz kalır.

**Verification:**
- [ ] `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml plugin`
- [ ] `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`
- [ ] `cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [ ] Manual check: ekleme/kaldırma sonrası scratch klasör ağacını ve `settings.json` `plugins` bölümünü incele.

**Dependencies:** Task 1.

**Files likely touched:**
- `crates/warp-station-core/src/plugin/registry.rs` (new)
- `crates/warp-station-core/src/settings.rs` (`PluginsSettings` + varsayılanlar)
- `crates/warp-station-core/src/paths.rs` (plugin klasörleri)
- `crates/warp-station-core/src/plugin/mod.rs` (re-export'lar)

**Estimated scope:** Medium (4 files)

## Task 3: Run plugin processes with single-instance NDJSON sessions

**Description:** Implement the headless process layer for local plugins: lazy spawn
from the installed package, `ui`/`invoke`/`open_window` requests over NDJSON
stdio, serialized in-flight requests, timeouts and typed errors, stderr logging,
and clean shutdown through the registry's disable/remove/drop paths. This is the
high-risk runtime task and comes before any UI work.

**Acceptance criteria:**
- [ ] Süreç yalnızca ilk `ui`/`invoke`/`open_window` isteğinde başlar; kayıt yükleme, ekleme veya etkinleştirme süreç başlatmaz. Aynı plugin id'si için eşzamanlı ilk istekler tek spawn üretir; ardışık istekler aynı süreci kullanır.
- [ ] Başlatma çalışma dizini paket klasörü, `WARP_STATION_PLUGIN_ID` / `_DIR` / `_DATA_DIR` ortamı ve mevcut Windows konsol gizleme yardımcısıyla yapılır; veri klasörü başlatmadan önce oluşturulur.
- [ ] İstek/yanıt çerçevelemesi id eşleşmesi, tek uçuşta istek ve sınırlı süre uygular; bozuk JSON, yanlış id, hata yanıtı, süreç çıkışı ve zaman aşımı tipik `PluginError`'a dönüşür; stdout protokole ayrılmıştır, stderr loglanır, panik yoktur.
- [ ] Disable/remove/drop süreci durdurur (stdin kapatma, kısa bekleme, gerekirse terminate ve reap); otomatik yeniden başlatma döngüsü yoktur, çıkıştan sonra yeni istek tekrar başlatabilir, geride yetim süreç kalmaz.
- [ ] Test-özel fixture plugin (test binary'sini yeniden çalıştıran üretim dışı sarmalayıcı) ile başlatma, tekil instance, eylem/pencere çağrıları, hata/timeout ve temiz kapanış test edilir; gerçek uygulama veya ağ kullanılmaz.

**Verification:**
- [ ] `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml plugin`
- [ ] `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml --test plugin_process`
- [ ] `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`
- [ ] `cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [ ] Manual check: fixture testinin bıraktığı PID/süreç kaydını incele; test sonrası çocuk süreç kalmadığını doğrula.

**Dependencies:** Task 1, Task 2.

**Files likely touched:**
- `crates/warp-station-core/src/plugin/process.rs` (new)
- `crates/warp-station-core/src/plugin/registry.rs` (oturum yaşam döngüsü bağlantısı)
- `crates/warp-station-core/src/plugin/mod.rs`
- `crates/warp-station-core/tests/plugin_process.rs` (new fixture test)

**Estimated scope:** Medium (4 files; high-risk core)

## Checkpoint A: Headless foundation

- [ ] `cargo build --locked` uygulamayı derler; core plugin testleri, fmt ve clippy temizdir.
- [ ] Sözleşme, kurulum/kaldırma ve süreç davranışı testlerle kanıtlanmıştır: tek instance, hata/timeout, temiz kapanış, ekleme/etkinleştirmede spawn yok.
- [ ] Yeni crate/dependency eklenmemiştir; `warp-station-core` gpui'siz kalmıştır.
- [ ] İnsan incelemesi: çekirdek sözleşme ve süreç yaklaşımı onaylanmadan UI görevlerine geçilmez.

## Phase 2 — Plugin management and live plugin experience

## Task 4: Add and manage plugins from Settings

**Description:** Wire the core plugin service into `Store` (one shared service
instance) and add the Plugins section under Settings → Apps and tools. A user can
add a local plugin folder (typed path or Browse…), see built-in and installed rows,
toggle enablement immediately, and remove third-party plugins with inline errors.
Plugin actions call the service directly and do not pass through the page's bulk
settings save.

**Acceptance criteria:**
- [ ] Ayarlar'da `settings-plugins` bölümü `Apps and tools` ailesinde, Suite apps'tan sonra ve Platforms'tan önce görünür; başlık/açıklama, birinci taraf katalog satırları (varsa), kurulu yerel plugin satırları, boş durum ve yardım metni çizilir.
- [ ] "Add plugin" alanında yol girişi, Browse… (`prompt_for_paths` klasör seçici) ve Add düğmesi vardır; boş yol veya işlem sırasında Add devre dışıdır. Geçerli fixture klasörü yazılıp eklenince kopyalanır, satır etkin görünür ve rail kataloğuna girer; işlem sırasında süreç başlamaz.
- [ ] Eksik/geçersiz manifest, ayrılmış/çakışan id, eksik platform çalıştırılabilir dosyası ve kopyalama hataları satır içinde açıkça gösterilir; hiçbir kısmi satır/rail/ayar değişikliği kalmaz.
- [ ] Etkinlik anahtarı ve `Remove` doğrudan `PluginService`/`SettingsService::update` yolundan yazılır; genel sayfa `save` yolu `plugins` alanına dokunmaz. Etkinleştirme süreç başlatmaz; kapatma süreç durdurma ve rail/fallback davranışını Task 3 servis API'si ve Task 6 uçtan uca doğrular. `Remove` yalnızca üçüncü taraf satırlarda bulunur, Station kopyasını siler, kaynak/veriyi korur.
- [ ] Bölüm mevcut Ayarlar filtreleme, otomatik kaydetme, erişilebilirlik, tema ve debug selector kurallarına uyar; `tests/settings_probe.rs` yeni bölüm için güncellenir ve diğer bölümler bozulmaz.

**Verification:**
- [ ] `cargo test --locked --test settings_probe`
- [ ] `cargo build --locked`
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --locked --all-targets -- -D warnings`
- [ ] Manual check: scratch HOME ile Settings → Plugins'i aç; fixture klasörünü yazıp ekle, anahtarı kapat/aç ve Remove'u dene. (Probe bu akışı da kapsar.)

**Dependencies:** Task 2.

**Files likely touched:**
- `src/store/plugins.rs` (new: plugin service ownership/accessors, settings-backed actions)
- `src/store/mod.rs` (service field/wiring)
- `src/ui/settings.rs` (Plugins section, add/toggle/remove UI)
- `tests/settings_probe.rs` (yeni bölüm ve çıkarılacak eski satır için güncelleme)

**Estimated scope:** Medium (4 files)

## Task 5: Show enabled plugins in the rail and render live embedded pages

**Description:** Build the first complete plugin UI path after Settings: an enabled
local plugin gets a rail item; selecting it starts/attaches the single plugin
process and opens a generic `PluginPage` that renders the plugin's validated view
blocks and forwards actions. Add the dynamic section routing, lazy page entities
and active/visible polling lifecycle.

**Acceptance criteria:**
- [ ] Etkin pluginler rail'de mevcut Pomodoro girdisinden sonra, Tools'tan önce görünür (Task 7 bunu tek katalogla koruyacak); etiket tek satır, üçüncü taraf girdileri standart plugin ikonlu, debug selector/erişilebilir ad sahiptir.
- [ ] `Section::Plugin` + ayrı `active_plugin` yönlendirmesi çalışır; seçili plugin için `PluginPage` entity'si tembel oluşturulur. Üçüncü taraf plugin ilk seçimde bir kez başlar/`ui` ister; ikinci seçim ikinci süreç başlatmaz.
- [ ] Sayfa `markdown`, `list`, `status`, `actions` bloklarını Station host bileşenleriyle çizer; action veya `action` taşıyan list satırı tıklaması `invoke` gönderir ve dönen görünümü uygular; işlem sırasında ilgili kontroller busy/disabled olur.
- [ ] Yükleme, boş görünüm ve hata durumları çizilir; sayfa yalnızca bölüm seçili, pencere etkin ve görünürken saniyede bir `ui` ister, gizlenince poll durur; geri dönüşte tazeler. Hata/retry'ın tam yaşam döngüsü Task 6'dadır.
- [ ] `tests/plugin_probe.rs` fixture plugin ile ekleme→rail→ilk seçim→sayfa render→action/invoke→poll duruşunu doğrular; mevcut probe'lar ve tasarım token'ları bozulmaz.

**Verification:**
- [ ] `cargo test --locked --test plugin_probe`
- [ ] `cargo test --locked --test pomodoro_probe`
- [ ] `cargo build --locked`
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --locked --all-targets -- -D warnings`
- [ ] Manual check: scratch HOME'da fixture plugin'i ekle, rail'den aç ve probe dışındaki render'ı gözle kontrol et (mümkünse).

**Dependencies:** Task 3, Task 4.

**Files likely touched:**
- `src/ui/plugins.rs` (new: rail item helper, `PluginPage`, block renderer)
- `src/ui/window.rs` (rail composition, `Section::Plugin`/`active_plugin`, page polling hookup)
- `src/ui/mod.rs` (`pub mod plugins;`)
- `src/store/plugins.rs` (page/service accessors gerekirse)
- `tests/plugin_probe.rs` (new)

**Estimated scope:** Medium (5 files; UI-heavy)

## Task 6: Open plugin windows and keep lifecycle and errors recoverable

**Description:** Complete the live plugin lifecycle: the optional own-window
action, error/retry behavior after failure/timeout/crash, and the disable/remove
transitions while a plugin page is active. This task proves that the plugin
experience is not a happy-path demo.

**Acceptance criteria:**
- [ ] Manifestte `window: true` ise sayfa başlığında erişilebilir "Open window" eylemi vardır ve `open_window` isteği gönderir; değilse eylem görünmez. Çağrı hatası sayfada görünür, ikinci süreç açılmaz.
- [ ] Plugin devre dışı bırakılınca veya kaldırılınca yönetilen süreç durur (Task 3), rail girişi kalkar, aktif sayfa Repos'a düşer, poll/istekler kesilir ve eski plugin sayfası tekrar kullanılmaz. Yeniden etkinleştirme rail'i geri getirir ama plugin seçilene kadar süreç başlatmaz; `Remove` kaynak/veriyi korur.
- [ ] Çöken, zaman aşımına uğrayan veya bozuk görünüm döndüren plugin sayfada açık hata + Retry gösterir; Retry tek bir süreç başlatır/yeniden kullanır ve otomatik yeniden başlatma döngüsü yoktur. UI thread'i bloklanmaz.
- [ ] `tests/plugin_probe.rs` senaryoları open window, hata/retry, disable/remove/fallback, re-enable ve tek-instance kurallarını kapsar; mevcut probe'lar yeşil kalır.

**Verification:**
- [ ] `cargo test --locked --test plugin_probe`
- [ ] `cargo test --locked --test pomodoro_probe`
- [ ] `cargo build --locked`
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --locked --all-targets -- -D warnings`
- [ ] Manual check: fixture plugin ile open_window çağrısının loglandığını, disable/remove sonrası rail/sayfa durumunu gözle.

**Dependencies:** Task 5.

**Files likely touched:**
- `src/ui/plugins.rs` (open window, error/retry, busy state)
- `src/ui/window.rs` (fallback/active page cleanup, rail refresh)
- `src/store/plugins.rs` (lifecycle/notification bağlantısı gerekirse)
- `tests/plugin_probe.rs`

**Estimated scope:** Medium (4 files)

## Checkpoint B: Local plugin end-to-end

- [ ] Yerel plugin akışı uçtan uca çalışır: Ayarlar'dan ekle → rail girişi → canlı sayfa → action/invoke → open window → disable/remove → Repos fallback; yeniden etkinleştirme süreç başlatmaz.
- [ ] `settings_probe`, `plugin_probe` ve mevcut `pomodoro_probe` geçer; uygulama derlenir; ilgili clippy/fmt temizdir.
- [ ] Tek instance kuralı ve yetim süreç olmaması probe/manual loglarla doğrulanmıştır; güvenlik uyarısı/ek onay yoktur.
- [ ] Tasarım kapıları (`theme_probe`, `family_shapes_probe`, `palette_probe`) yeni plugin yüzeylerinde temiz geçer.
- [ ] İnsan incelemesi: plugin UX'i ve yaşam döngüsü onaylanmadan Pomodoro göçüne geçilmez.

## Phase 3 — Pomodoro migration and documentation

## Task 7: Register Pomodoro as a built-in plugin and route it through the plugin rail

**Description:** Register `pomodoro` as a first-party plugin in the shared service
with its metadata, default-enabled behavior and legacy `pomodoro.enable_pomodoro`
fallback. Replace the hard-coded rail item and `pomodoro_enabled` routing with the
catalog-driven plugin rail, while rendering the existing rich `PomodoroPage` as its
custom page. This task keeps the old Settings row alive as a transitional source
of the legacy preference.

**Acceptance criteria:**
- [ ] Birinci taraf katalog kaydı: id `pomodoro`, ad/ikon (timer) mevcut değerlerle, varsayılan etkin; `plugins.enabled` içinde kayıt yoksa eski `pomodoro.enable_pomodoro` (yoksa `true`) etkinliği belirler.
- [ ] Sabit rail girdisi ve eski `pomodoro_enabled` yönlendirmesi kaldırılır; rail sırası Summary → Pomodoro → kurulu pluginler → Tools olur ve tek Pomodoro girişi vardır. Mevcut `rail-pomodoro` / `pomodoro-page` selector'ları ve `WARP_STATION_PAGE=pomodoro` davranışı korunur.
- [ ] Pomodoro seçilince `warp-pomodoro` başlatılmaz; zengin sayfa, polling, door komutları, "Open Pomodoro" ve kapalı/eksik uygulama mesajları aynen çalışır. Eski ayarla kapalıysa rail girişi yoktur ve Repos'a düşülür; kapatmak çalışan uygulamayı öldürmez.
- [ ] `tests/pomodoro_probe.rs` plugin rail düzenine göre güncellenir ve geçer; plugin probe regresyonu geçer; bu görevde eski Settings satırı hâlâ eski ayarı yazmaya devam eder.

**Verification:**
- [ ] `cargo test --locked --test pomodoro_probe`
- [ ] `cargo test --locked --test plugin_probe`
- [ ] `cargo build --locked`
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --locked --all-targets -- -D warnings`
- [ ] Manual check: scratch HOME'da Pomodoro etkin/default ve eski ayarla kapalı senaryolarında rail/sayfa davranışını gözle.

**Dependencies:** Task 4, Task 5, Task 6.

**Files likely touched:**
- `src/store/plugins.rs` (built-in Pomodoro kaydı ve legacy fallback)
- `src/ui/window.rs` (katalog rail'i, Pomodoro custom page yönlendirmesi)
- `src/ui/plugins.rs` (özel sayfa kancası gerekirse)
- `tests/pomodoro_probe.rs`

**Estimated scope:** Medium (4 files)

## Task 8: Move Pomodoro management into Plugins and remove the Suite apps toggle

**Description:** Finish the Pomodoro migration in Settings: remove the old
"Enable Pomodoro" row from Suite apps, update that section's copy, and let the
Plugins section's built-in Pomodoro switch be the single visible control. Toggling
writes `plugins.enabled.pomodoro` through the plugin service and hides/shows the
rail without killing a running timer app.

**Acceptance criteria:**
- [ ] Suite apps'tan "Enable Pomodoro" satırı kaldırılır; açıklama yalnızca Notes ve SnapIt'i anar; Notes ve SnapIt satırları değişmeden kalır.
- [ ] Plugins bölümünde Pomodoro birinci taraf katalog satırı olarak anahtarıyla görünür; anahtar anında `plugins.enabled.pomodoro` yazar; rail girişi, poll/fallback ve Repos davranışı Task 7'deki plugin rail'iyle tutarlıdır.
- [ ] Eski `pomodoro.enable_pomodoro=false` tercihi olan kullanıcıda satır kapalı gelir; yeni haritada açık değer yazılınca yeni durum kazanır, eski alan dokunulmadan kalır; varsayılan yeni kullanıcıda etkindir.
- [ ] `tests/settings_probe.rs` yeni Plugins bölümü ve kaldırılan eski satır için güncellenir; `tests/pomodoro_probe.rs` toggle/fallback/pasif davranışı kapsar; SnapIt davranışı değişmez.

**Verification:**
- [ ] `cargo test --locked --test pomodoro_probe --test settings_probe`
- [ ] `cargo test --locked --test plugin_probe`
- [ ] `cargo build --locked`
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --locked --all-targets -- -D warnings`
- [ ] Manual check: Settings → Suite apps ve Settings → Plugins ekranlarında Pomodoro'nun yalnızca yeni yerde yönetildiğini doğrula.

**Dependencies:** Task 4, Task 7.

**Files likely touched:**
- `src/ui/settings.rs` (eski satırın kaldırılması, Suite apps metni, Plugins toggle'ı)
- `tests/settings_probe.rs`
- `tests/pomodoro_probe.rs`
- `src/store/plugins.rs` (fallback/etkinlik yazımı gerekirse)

**Estimated scope:** Medium (4 files)

## Task 9: Document plugin authoring and complete the V1 verification

**Description:** Write the plugin author reference and update the user-facing and
shared settings documentation, then run the full quality bar and the end-to-end
manual smoke to close V1.

**Acceptance criteria:**
- [ ] `docs/plugins.md`: paket klasörü, `plugin.json` alanları/doğrulama, platform executable ve güvenli yollar, çalışma dizini/ortam değişkenleri/veri klasörü, NDJSON protokolü ve üç metot, dört UI bloğu + ton/eylem kuralları, yaşam döngüsü/pencere ve güven sınırı örneklerle anlatılır.
- [ ] `README.md` plugin desteğini ve plugin ekleme yolunu özetler; mevcut Pomodoro/SnapIt anlatımıyla çelişmez. `warp-suite/docs/agents/settings-schema.md` yeni `plugins` bölümünü, sıralamayı, etkinlik kurallarını ve Pomodoro geri dönüşünü kaydeder.
- [ ] Doküman örnekleri fixture/protokol testleriyle tutarlıdır; `plugin.json` örneği gerçek doğrulayıcıdan geçer ve blok örnekleri V1 şemasına uyar.
- [ ] Nihai doğrulama komutları yeşil geçer; test sayısı azalmaz, yeni `#[allow]`/stub/atlanan test yoktur.

**Verification:**
- [ ] `cargo fmt --all --check` ve `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`
- [ ] `cargo clippy --locked --all-targets -- -D warnings` ve `cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [ ] `cargo test --locked` ve `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml`
- [ ] `cargo test --locked --test theme_probe --test family_shapes_probe --test palette_probe -- --test-threads=1`
- [ ] `cargo build --locked` ve `python3 scripts/version.py check`
- [ ] Manual check: scratch HOME'da yerel fixture plugin ekle/çalıştır/pencere/kapat/kaldır; Pomodoro'nun default ve eski-kapalı tercih durumlarını; SnapIt/Notes yüzeylerinin değişmediğini doğrula.

**Dependencies:** Task 1–8.

**Files likely touched:**
- `docs/plugins.md` (new)
- `README.md`
- `../warp-suite/docs/agents/settings-schema.md`

**Estimated scope:** Medium (3 files)

## Checkpoint C: Complete V1

- [ ] SPEC.md'deki tüm Success Criteria sağlanmıştır; Pomodoro plugin göçü ve eski tercih uyumu doğrulanmıştır; SnapIt/Notes regresyonsuzdur.
- [ ] Format, clippy, app ve core testleri, design-token kapıları, build ve version komutlarının tamamı yeşildir; test sayısı düşmemiştir; yeni bastırma/stub/atlanan test yoktur (gerekçesiz).
- [ ] Local plugin uçtan uca akışı ve Pomodoro senaryoları scratch HOME'da manuel olarak da doğrulanmıştır.
- [ ] Dokümantasyon (README, `docs/plugins.md`, ayar şeması) uygulamayla tutarlıdır.
- [ ] İnsan nihai incelemesi ve planın kapatılması.
