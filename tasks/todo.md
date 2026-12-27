# Task List: Installer-Managed Packages (Apps + Plugins)

Source spec: [SPEC-installer-packages.md](../SPEC-installer-packages.md) (delta)
Base spec: [SPEC.md](../SPEC.md) — Station Plugin Desteği — V1
Plan: [tasks/plan.md](plan.md)
Durum: uygulama tamamlandı (2026-12-27); bağımsız doğrulamalar yeşil, insan nihai incelemesi bekliyor.

## Phase 0 — Completed V1 baseline

## Task 1: Define the plugin manifest and declarative view contracts (done)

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

**Estimated scope:** Medium (5 files) — tamamlandı (`04d88dc`).

## Phase 1 — Package registry and Installer catalog

## Task 2: Add the shared package registry in `warpui-kit-platform`

**Description:** Define the canonical package identity/state contract shared by Warp
Installer and Station: package kinds, sources, dependencies, installed/local-source
records, and atomic access to `~/.warp/packages.json`. No Installer CLI or Station
UI in this task.

**Acceptance criteria:**
- [x] Kanonik `PackageId` biçimi `kind:id`; `app` / `plugin` türleri; `channel`, `suite`, `local-build`, `local-plugin` kaynakları; geçersiz kimlik/kaynak reddi; serde round-trip.
- [x] Paket kaydı alanları: kimlik, tür, ad, sürüm, platform, kaynak ayrıntısı, `installed`, dosyalar, çalıştırılabilir/install yolu, `requires`, yeniden kurulabilir yerel kaynak bilgisi; **aktivasyon alanı yok**.
- [x] `~/.warp/packages.json` `schema_version: 1`; eksik dosya boş kayıt; atomik/kilitli yazma; bozuk veya yeni sürüm dosya açık hata; bilinmeyen alanları güvenli okuma; yerel kaynak kaydı paket kapalıyken de korunur.
- [x] API, Installer ve Station'ın ihtiyaç duyduğu sorgu/güncelleme işlemlerini sunar; `warpui-kit-platform` gpui'sizdir; birim testleri şema, kilit ve bozuk dosya davranışını kapsar.

**Verification:**
- [x] `cargo test -p warpui-kit-platform` (153 passed; doc-tests 2 passed, 1 pre-existing ignored; review fixes `05cdeac2`)
- [x] `cargo clippy -p warpui-kit-platform --all-targets -- -D warnings`
- [x] `cargo fmt -p warpui-kit-platform -- --check` (warp-suite kökünden; workspace geneli `cargo fmt --all --check` ilgisiz linked `warp-flow` dosyaları yüzünden kırmızı, bu görevde dokunulmadı)
- [x] Manual check: geçici bir HOME'da yazılan `packages.json` örneğini ve bozuk dosya hatasını incele (temporary-directory testleriyle doğrulandı).

**Dependencies:** None.

**Files likely touched:**
- `kits/warpui-kit-platform/src/packages.rs` (new)
- `kits/warpui-kit-platform/src/lib.rs`

**Estimated scope:** Small (2 files; shared contract, high leverage)

## Task 3: Add suite release package index and per-package bundle registration

**Description:** Teach the combined suite release to carry a package index and teach
`install --bundle` to register its app packages (and future plugin entries) in the
shared package registry, recording file ownership and the bundle source path. Old
index-less bundles keep their legacy whole-bundle behavior.

**Acceptance criteria:**
- [x] `warp-installer suite assemble` bundle'a paket indeksi ekler: paket kimliği, tür, sürüm, platform, sahip olunan dosyalar, `requires` ve gerekli çalıştırılabilir bilgisi; plugin türü indeks şemasında temsil edilebilir.
- [x] `install --bundle` indeksi okur, paketleri paylaşılan paket kaydına yazar, bundle kaynak yolunu ve paket başına dosya sahipliğini kaydeder; `~/.warp/apps.json` ve mevcut bundle dosya yerleşimi korunur.
- [x] `uninstall --bundle` paket kayıtlarını ve dosyaları temizler; indekssiz eski bundle'lar eski toplu kurulum/kaldırma davranışıyla çalışmaya devam eder.
- [x] Bir pakete ait dosyalar daha sonra tekil kaldırma için sorgulanabilir; ortak/bundle'a ait dosyalar paket sahipliğine girmez; testler fixture bundle ile bunu doğrular.

**Verification:**
- [x] `cargo test -p warp-installer` (46 unit + 13 CLI testi geçti)
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo fmt -p warp-installer -- --check` (warp-suite kökünden; workspace geneli `cargo fmt --all --check` ilgisiz linked `warp-flow` dosyaları yüzünden kırmızı, dokunulmadı)
- [x] Manual check: geçici HOME'da fixture bundle kurulumundan sonra `packages.json` kayıtlarını ve bundle kaldırmasını incele (CLI test fixture'larıyla doğrulandı).

**Dependencies:** Task 2.

**Files likely touched:**
- `tools/warp-installer/src/engine/suite.rs`
- `tools/warp-installer/src/engine/install.rs`
- `tools/warp-installer/src/engine/package.rs`
- `tools/warp-installer/src/engine/cli.rs`
- `tools/warp-installer/tests/cli.rs`

**Estimated scope:** Medium (5 files)

## Task 4: Add the Installer package catalog and `packages list`

**Description:** Add the read model and user-facing catalog: merge installed packages
from `packages.json` with available app packages from channel manifests, suite bundle
package indexes, local build payloads, and known local sources. Add the
`warp-installer packages list` command.

**Acceptance criteria:**
- [x] `warp-installer packages list` kanonik id, tür, ad, sürüm, kaynak(lar), `installed` / `not installed`, platform ve `requires` gösterir; kurulu paketler ve bilinen kaynaklardan kullanılabilir paketler listelenir.
- [x] Kanal kaynağı varsayılan kanaldan veya `--channel` seçiminden okunur; suite paketleri bundle paket indeksinden, local-build paketleri suite payload'larından, local-plugin kaydı paket kaydındaki bilinen kaynaklardan gelir; kaynağı bulunamayan paket "unavailable" olarak kalır.
- [x] `--installed`, `--available`, `--kind app|plugin` ve `--channel NAME` filtreleri çalışır; komut salt-okunurdur, dosya/ayar değiştirmez; bilinmeyen seçenekler mevcut CLI hata sözleşmesiyle reddedilir.
- [x] CLI testleri temp HOME ve yerel kanal/bundle fixture'ları kullanır; plugin türü kayıtları (varsa) listelenebilir, plugin yayın kaynakları Task 9'da tamamlanır.

**Verification:**
- [x] `cargo test -p warp-installer` (46 unit + 13 CLI + 8 packages CLI testi geçti)
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo fmt -p warp-installer -- --check` (warp-suite kökünden; workspace geneli `cargo fmt --all --check` ilgisiz linked `warp-flow` dosyaları yüzünden kırmızı, dokunulmadı)
- [x] Manual check: fixture HOME'da `warp-installer packages list` ve filtreleri çalıştırılır (CLI testleri + smoke).

**Dependencies:** Task 2, Task 3.

**Files likely touched:**
- `tools/warp-installer/src/engine/packages.rs` (new; catalog)
- `tools/warp-installer/src/engine/cli.rs`
- `tools/warp-installer/src/engine/mod.rs`
- `tools/warp-installer/tests/packages.rs` (new)
- `tools/warp-installer/src/engine/channel.rs` (`read_manifest`)
- `tools/warp-installer/src/lib.rs` (`packages` routing)

**Estimated scope:** Medium (6 files)

## Task 5: Implement `packages on/off` for app packages and keep legacy state in sync

**Description:** Add the toggle operations for app packages across channel, suite
bundle, and local-build sources, including source selection, per-package bundle
removal, close-prompt safety, `--dry-run`, `--yes`, idempotency, and app install-mode
rules. Keep existing `install`/`update`/`uninstall` commands and the package registry
consistent, migrating existing legacy state.

**Acceptance criteria:**
- [x] `packages on app:<id>` kaynak seçimini (belirsizlikte hata), artifact doğrulamasını ve kurulumu yapar; zaten kuruluysa no-op döner; `--dry-run` hiçbir şeyi değiştirmez; `--source channel|suite|local-build` ve `--channel` uygun kaynaklarla çalışır.
- [x] `packages off app:<id>` kurulu değilse idempotent no-op; kurulu paketin bağımlıları varsa hiçbir şeyi kaldırmadan reddeder; suite bundle'dan tekil paketi kaldırır, diğer paketleri etkilemez; uygulama verisi/ayarları korunur.
- [x] `install --bundle`, `install --local`, `update`, `uninstall --app/--all/--bundle` mevcut davranışlarını korur ve paket kaydını günceller; eski `channel-state.json` / `bundle-install.json` verisi ilk çalıştırmada tutarlı biçimde paket kaydına yansıtılır; app kurulum kipi kuralları korunur.
- [x] `on/off` aktivasyon durumunu değiştirmez; çalışan ilgili süreçler mevcut kapatma sözleşmesiyle yönetilir; başarısız işlem paketi `installed` göstermez; testler tüm app kaynaklarını ve eski komut regresyonlarını kapsar.

**Verification:**
- [x] `cargo test -p warp-installer` (47 unit + 13 CLI + 22 packages testi geçti)
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo fmt -p warp-installer -- --check` (warp-suite kökünden; workspace geneli `cargo fmt --all --check` ilgisiz linked `warp-flow` dosyaları yüzünden kırmızı, dokunulmadı)
- [x] Manual check: fixture HOME'da kanal, suite bundle ve local-build kaynaklarından `packages list/on/off` ve eski `install`/`uninstall` akışları çalıştırılır (CLI fixture'larıyla doğrulandı).

**Dependencies:** Task 2, Task 3, Task 4.

**Files likely touched:**
- `tools/warp-installer/src/engine/packages.rs`
- `tools/warp-installer/src/engine/cli.rs`
- `tools/warp-installer/src/engine/install.rs`
- `tools/warp-installer/src/engine/channel.rs`
- `tools/warp-installer/tests/packages.rs`
- `tools/warp-installer/tests/cli.rs` (test fixture isolation)

**Estimated scope:** Medium (6 files; installer-heavy)

## Checkpoint A: Installer package foundation

- [x] `warpui-kit-platform` ve `warp-installer` testleri, fmt ve clippy yeşil; kit paket API'si ve CLI çalışır.
- [x] App paketleri kanal, suite bundle ve local-build kaynaklarından listelenip açılıp kapatılabiliyor; tekil suite paketi kaldırma diğer paketleri bozmuyor.
- [x] Eski Installer komutları, `apps.json` ve durum dosyalarıyla uyum korunmuş; geçiş testleri geçiyor; `on/off` aktivasyonu değiştirmiyor.
- [ ] İnsan incelemesi: paket kaydı/CLI sözleşmesi ve göç davranışı onaylanmadan plugin yaşam döngüsüne geçilmez.

## Phase 2 — Plugin packages and full lifecycle

## Task 6: Extend `plugin.json` for `requires` and app-backed packages

**Description:** Extend the approved manifest contract with optional package
requirements and allow an app-backed plugin to omit its own executable when it
declares requirements. Standalone plugins keep the existing executable rules.

**Acceptance criteria:**
- [x] `plugin.json` `requires` alanı kanonik `app:`/`plugin:` kimliklerinden oluşan dizi; boş/geçersiz/tekrarlı/kendine bağımlı girdiler reddedilir; `executable` yoksa `requires` boş olamaz; ikisi birlikte olabilir.
- [x] `executable` varken mevcut V1 doğrulaması (geçerli platform girdisi, paket içi göreli yol, dosya mevcut, Unix'te çalıştırılabilir) aynen uygulanır; app-backed manifest örneği (`plugin:pomodoro` → `app:warp-pomodoro`) geçerli kabul edilir.
- [x] Mevcut manifest/görünüm testleri yeni kurallara göre güncellenir; bilinmeyen alanlar ve diğer V1 kuralları korunur; core crate gpui'siz kalır.

**Verification:**
- [x] `cargo test --manifest-path crates/warp-station-core/Cargo.toml plugin` (`plugin_contract` 27 passed, `plugin_process` 18 passed; tam core suite 443 passed; first-party `pomodoro` genel giriş noktasından geçer, yerel ekleme `validate_local_install` ile reddedilir)
- [x] `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`
- [x] `cargo clippy --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [x] Manual check: app-backed ve self-contained iki örnek manifestin kabul/ret mesajlarını gözden geçir.

**Dependencies:** Task 1.

**Files likely touched:**
- `crates/warp-station-core/src/plugin/manifest.rs`
- `crates/warp-station-core/src/plugin/mod.rs`
- `crates/warp-station-core/tests/plugin_contract.rs`
- `crates/warp-station-core/Cargo.lock` (cargo lockfile refresh)

**Estimated scope:** Medium (4 files)

## Task 7: Add plugin package sources, build and packaging to the Installer

**Description:** Make plugin packages first-class build inputs: declare plugin package
sources in suite package configuration (including the first-party `plugin:pomodoro`
entry with `app:warp-pomodoro` requirement), validate/package them for platforms, and
support manifest-only app-backed plugin artifacts.

**Acceptance criteria:**
- [x] Suite paket yapılandırması plugin paketi girdilerini kabul eder (kaynak/pin ve `requires`); ilk birinci taraf girdi `plugin:pomodoro` → `app:warp-pomodoro` olur; app-backed manifest-only paketler üretilebilir.
- [x] Plugin paketi doğrulaması `requires`/executable kurallarını uygular; geçersiz paket build'de net hatayla reddedilir; paketleme platform arşivi, sürüm ve fingerprint/değişen-only davranışıyla uygulamalarla aynı hattı kullanır.
- [x] Build çıktısı plugin paketinin kimliği, sürümü, platformu, bağımlılıkları ve artifact bilgisini içerir; testler geçerli/geçersiz plugin kaynaklarını ve bağımlılık reddini kapsar.

**Verification:**
- [x] `cargo test -p warp-installer` (47 unit + 13 CLI + 22 packages + 18 plugins testi geçti)
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo fmt -p warp-installer -- --check` (warp-suite kökünden; workspace geneli `cargo fmt --all --check` ilgisiz linked `warp-flow` dosyaları yüzünden kırmızı, dokunulmadı)
- [x] Manual check: fixture suite'te `plugin:pomodoro` için build/package çıktısını incele (fixture/CLI testleriyle doğrulandı; `dist/linux-x64/plugins/pomodoro/`).

**Dependencies:** Task 2, Task 5, Task 6.

**Files likely touched:**
- `tools/warp-installer/src/engine/plugins.rs` (new)
- `tools/warp-installer/src/engine/config.rs` (plugin paket girdileri)
- `tools/warp-installer/src/engine/build.rs`
- `suite.toml`
- `tools/warp-installer/tests/plugins.rs` (new)
- `tools/warp-installer/src/engine/cli.rs` (`--plugin`, build output)
- `tools/warp-installer/src/engine/mod.rs`
- `plugins/pomodoro/plugin.json` (first-party manifest-only package source)
- `docs/agents/delivery.md`, `tools/warp-installer/README.md` (plugin build docs)

**Estimated scope:** Medium (10 files incl. docs/first-party manifest; installer-heavy)

## Task 8: Publish plugin packages through channels and suite releases

**Description:** Extend channel publication and suite assembly so plugin packages are
first-class published artifacts: channel manifest gains an optional `plugins` section
with digests/tags/retention, and combined suite bundles carry plugin packages in their
package index for installation.

**Acceptance criteria:**
- [x] Kanal manifesti `schema_version: 1` kalır ve opsiyonel `plugins` bölümüyle plugin paketlerini taşır; publish digest/boyut/retention kurallarını uygular, artifact alanı app'lerle çakışmaz; eski istemciler `plugins` alanını yok sayar.
- [x] `channel publish` suite'te tanımlı plugin paketlerini yayınlar; yerel git fixture'larıyla plugin manifest girişi, tag ve eski uygulama yayınlarının regresyonu test edilir.
- [x] `suite assemble` plugin paketlerini ve paket indeksindeki plugin girdilerini bundle'a ekler; `install --bundle` bu paketleri kaydedebilir; plugin'siz eski bundle davranışı korunur.

**Verification:**
- [x] `cargo test -p warp-installer` (52 unit + 13 CLI + 28 packages + 29 plugins testi geçti)
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo fmt -p warp-installer -- --check` (warp-suite kökünden; workspace geneli `cargo fmt --all --check` ilgisiz linked `warp-flow` dosyaları yüzünden kırmızı, dokunulmadı)
- [x] Manual check: fixture kanal manifestinde `plugins` bölümünü ve assembled suite bundle'ının paket indeksini incele (CLI testleriyle doğrulandı).

**Dependencies:** Task 3, Task 7.

**Files likely touched:**
- `tools/warp-installer/src/engine/channel.rs`
- `tools/warp-installer/src/engine/suite.rs`
- `tools/warp-installer/src/engine/build.rs`
- `tools/warp-installer/src/engine/cli.rs`
- `tools/warp-installer/tests/plugins.rs`
- `tools/warp-installer/src/engine/install.rs` (bundle plugin mapping/registration)
- `tools/warp-installer/src/engine/packages.rs` (plugin install roots/confinement)
- `tools/warp-installer/src/engine/plugins.rs` (path helper)

**Estimated scope:** Medium (8 files)

## Task 9: Install and toggle plugin packages with dependencies and local sources

**Description:** Complete plugin delivery in the package layer: catalog plugin entries
from channel/suite/local-plugin sources, install/uninstall plugin packages with app
dependencies, install into Station's plugin directory, keep local-plugin source records
for reinstall, and make channel `update` cover plugin packages.

**Acceptance criteria:**
- [x] `packages list` plugin paketlerini kanal, suite bundle ve kayıtlı `local-plugin` kaynaklarından gösterir; `packages on plugin:<id>` paketi Station'ın plugin klasörüne (`~/.warp/station/plugins/<id>/`) kurar, eksik `requires` app paketlerini otomatik kurar.
- [x] `plugin:pomodoro` gibi bağımlı bir paket `app:warp-pomodoro` kurulmadan kurulmaz; `packages off` bağımlı bir paket varken hedef bağımlılığı reddeder; bağımlıyı kapatmak bağımlılığı kaldırmaz; plugin verisi ve yerel kaynak kaydı korunur.
- [x] Kayıtlı `local-plugin` kaynağından `off` sonrası `on` yeniden kurulum yapar; kaynak klasör yoksa açık hata verir; `packages off` kurulu plugin kopyasını kaldırır, uygulama kaydı/`packages.json` tutarlı kalır.
- [x] Kanal `update` plugin paketlerini de günceller ve app seçicileri mevcut anlamda kalır; app komutları regresyona uğramaz; testler plugin kaynaklarını, bağımlılık sırasını, reddi ve yerel yeniden kurulumu kapsar.

**Verification:**
- [x] `cargo test -p warp-installer` (54 unit + 13 CLI + 42 packages + 31 plugins testi geçti)
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo fmt -p warp-installer -- --check` (warp-suite kökünden; workspace geneli `cargo fmt --all --check` ilgisiz linked `warp-flow` dosyaları yüzünden kırmızı, dokunulmadı)
- [x] Manual check: fixture kanal/bundle'dan `packages on plugin:pomodoro` ve `off` çalıştırılır; `packages.json` ile plugin klasörü incelenir (CLI fixture'larıyla doğrulandı).

**Dependencies:** Task 4, Task 5, Task 6, Task 7, Task 8.

**Files likely touched:**
- `tools/warp-installer/src/engine/packages.rs`
- `tools/warp-installer/src/engine/install.rs`
- `tools/warp-installer/src/engine/channel.rs`
- `tools/warp-installer/src/engine/cli.rs`
- `tools/warp-installer/tests/packages.rs`
- `tools/warp-installer/src/engine/plugins.rs` (plugin manifest/cycle helpers)
- `tools/warp-installer/tests/plugins.rs` (channel plugin update/publish cycle tests)

**Estimated scope:** Medium (7 files; installer-heavy)

## Checkpoint B: Plugin package lifecycle

- [x] Plugin paketleri suite kaynağı olarak build/package, channel publish, suite release, `update` ve `packages on/off` hattından geçiyor.
- [x] `plugin:pomodoro` → `app:warp-pomodoro` bağımlılığı kuruluyor; bağımlıyı kaldırma reddi, yerel plugin yeniden kurulumu ve veri koruma testleri geçiyor.
- [x] Eski app komutları/yayınları ve eski bundle davranışı regresyonsuz; kit + Installer test/fmt/clippy yeşil.
- [ ] İnsan incelemesi: plugin paket sözleşmesi ve publish/install davranışı onaylanmadan Station aktivasyonuna geçilmez.

## Phase 3 — Station activation and runtime core

## Task 10: Run plugin processes with single-instance NDJSON sessions

**Description:** Implement the headless process layer for installed plugin packages:
lazy spawn, `ui`/`invoke`/`open_window` over NDJSON stdio, serialized requests,
timeouts and typed errors, stderr logging, clean stop and single-instance rules. This
carries forward V1's paused process task; installation is now owned by the package
layer.

**Acceptance criteria:**
- [x] Süreç yalnızca ilk `ui`/`invoke`/`open_window` isteğinde başlar; aynı plugin id'si için eşzamanlı ilk istekler tek spawn üretir, ardışık istekler aynı süreci kullanır; kayıt yükleme/aktivasyon kendiliğinden süreç başlatmaz.
- [x] Başlatma çalışma dizini paket klasörü, `WARP_STATION_PLUGIN_ID`/`_DIR`/`_DATA_DIR` ortamı ve Windows konsol gizlemeyle yapılır; veri klasörü başlatmadan önce oluşturulur.
- [x] NDJSON istek/yanıtları id eşleşmesi, tek uçuşta istek ve sınırlı süre uygular; bozuk JSON, yanlış id, hata yanıtı, süreç çıkışı ve zaman aşımı tipik `PluginError`'a dönüşür; panik yoktur.
- [x] Durdurma stdin'i kapatır, kısa beklemeden sonra gerekirse terminate/reap eder; otomatik yeniden başlatma döngüsü yoktur, geride yetim süreç kalmaz; test-özel fixture süreci ile test edilir.

**Verification:**
- [x] `cargo test --manifest-path crates/warp-station-core/Cargo.toml plugin` (`plugin_contract` 25 passed, `plugin_process` 18 passed; tam core suite geçti; review fixes `6de6a49`)
- [x] `cargo test --manifest-path crates/warp-station-core/Cargo.toml --test plugin_process`
- [x] `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`
- [x] `cargo clippy --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- [x] Manual check: fixture testinin bıraktığı PID/süreç kaydını incele; test sonrası çocuk süreç kalmadığını doğrula.

**Dependencies:** Task 1.

**Files likely touched:**
- `crates/warp-station-core/src/plugin/process.rs` (new)
- `crates/warp-station-core/src/plugin/mod.rs`
- `crates/warp-station-core/tests/plugin_process.rs` (new)
- `crates/warp-station-core/tests/support/plugin_fixture.rs` (test-only fixture)
- `crates/warp-station-core/tests/spawn_guard.rs` (`plugin/process.rs` spawn guard'ına eklendi)

**Estimated scope:** Medium (5 files; high-risk core)

## Task 11: Read Installer package state and drive plugin activation in Station

**Description:** Connect Station's Store and plugin runtime to the shared package
registry: derive installed plugin packages, keep activation in Station's
`plugins.enabled` map, validate required packages, refresh when Installer changes
packages, and expose activation state for the UI. No new Packages section.

**Acceptance criteria:**
- [x] Station `~/.warp/packages.json` kaydını paylaşılan kit API'siyle okur; kurulu plugin paketleri (`kind=plugin`, `installed`) plugin listesinin kaynağıdır; Station ayarlarında ayrı bir `plugins.installed` listesi tutulmaz.
- [x] Aktivasyon `plugins.enabled` haritasında kalır; yalnızca kurulu ve tüm `requires` paketleri kurulu plugin etkinleştirilebilir; eksik bağımlılık/okunamayan kayıt açık hata verir, Installer aktivasyonu değiştirmez.
- [x] Station paket kaydını başlangıçta, odak/Ayarlar açılışında ve çalışırken kısa periyodik kontrolde yeniler; Installer `on/off` sonrası durum yeniden başlatma olmadan görünür ve kaldırılan aktif paketin runtime'ı temizlenir.
- [x] Kurulu olmayan veya bozuk kayıtlı paketler için dayanıklı hata durumu vardır; aktivasyon tercihleri kaldırma sonrası silinmez, paket yokken etkisiz kalır; testler fixture paket kaydıyla bu geçişleri kapsar.

**Verification:**
- [x] `cargo test --locked --test plugin_probe` (14 test geçti)
- [x] `cargo test --locked` (49 test hedefi geçti)
- [x] `cargo build --locked`
- [x] `cargo fmt --all --check`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] Manual check: scratch HOME'daki fixture `packages.json` ile kurulu/pasif/eksik bağımlılık durumlarını gözden geçir (headless probe ile doğrulandı).

**Dependencies:** Task 2, Task 4, Task 9, Task 10.

**Files likely touched:**
- `crates/warp-station-core/src/plugin/packages.rs` (new)
- `src/store/plugins.rs` (new)
- `src/store/mod.rs`
- `tests/plugin_probe.rs` (new/güncelleme)
- `crates/warp-station-core/src/plugin/mod.rs` (re-exports)
- `crates/warp-station-core/src/settings.rs` (`plugins.enabled`)
- `crates/warp-station-core/src/paths.rs` (plugin dirs)
- `src/main.rs` (beat + quit shutdown)
- `src/ui/window.rs` (Settings-open refresh hook)

**Estimated scope:** Medium (9 files across core and Store; large surface)

## Task 12: Put activation and Add plugin into Settings

**Description:** Update the existing Settings sections to the new authority model:
Plugins lists installed plugin packages with activation switches and retains **Add
plugin** (now installing through the shared package layer and activating); Suite apps
activation rows are gated to installed app packages; Remove leaves Station.

**Acceptance criteria:**
- [x] Ayarlar → Plugins bölümü yalnızca kurulu plugin paketlerini listeler; ad/sürüm, gerekli paketler ve etkinleştirme anahtarı vardır; kurulu olmayan/bağımlılığı eksik plugin etkinleştirilemez ve neden gösterilir.
- [x] **Add plugin** korunur: klasör seçimi/doğrulama sonrası paket katmanı üzerinden `local-plugin` kurulumu yapar ve plugin'i etkinleştirir; girdi Installer'ın görebileceği paket kaydında görünür; başarısızlıkta kısmi kayıt olmaz.
- [x] Plugins bölümünde **Remove** eylemi yoktur (kaldırma `warp-installer packages off plugin:<id>`); Suite apps satırları yalnızca ilgili app paketi kuruluysa görünür ve mevcut aktivasyon ayarlarını korur; paket kaydı değişimleri yansır.
- [x] Plugin varyantı `SettingsPage`'in toplu `save` yoluyla ezilmez; Settings filtre/erişilebilirlik/tema kuralları korunur; `tests/settings_probe.rs` güncellenir.

**Verification:**
- [x] `cargo test --locked --test settings_probe` (25 test geçti)
- [x] `cargo test --locked --test plugin_probe` (45 test geçti)
- [x] `cargo build --locked`
- [x] `cargo fmt --all --check`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] Manual check: scratch HOME'da Plugins satırları, Add plugin ve Suite apps görünürlüğünü incele (probe fixture'larıyla doğrulandı).

**Dependencies:** Task 9, Task 11.

**Files likely touched:**
- `src/ui/settings.rs`
- `src/store/plugins.rs`
- `src/store/mod.rs`
- `crates/warp-station-core/src/settings.rs` (fallible settings write semantics)
- `tests/settings_probe.rs`
- `tests/plugin_probe.rs`

**Estimated scope:** Medium (6 files)

## Checkpoint C: Activation core

- [x] Station paket kaydını okuyor; kurulu plugin/uygulama görünürlüğü, aktivasyon haritası, bağımlılık kapısı ve çalışırken yenileme testleri geçiyor.
- [x] Add plugin paket katmanı üzerinden kuruyor ve etkinleştiriyor; Remove Installer'a taşınmış; Installer `on` aktivasyonu değiştirmiyor.
- [x] `plugin_probe`, `settings_probe` ve mevcut suite'ler yeşil; app aktivasyon satırları yalnızca kurulu paketlerde görünüyor.
- [ ] İnsan incelemesi: aktivasyon sahipliği ve Settings davranışı onaylanmadan rail/sayfa işlerine geçilmez.

## Phase 4 — Plugin UI and Pomodoro

## Task 13: Show active plugins in the rail and render live embedded pages

**Description:** Build the user-facing plugin surface on top of activation and package
state: activated installed plugins get a rail entry; selecting one starts/attaches its
single process and renders the declarative page with Markdown, lists, status and
actions, refreshed only while visible.

**Acceptance criteria:**
- [x] Yalnızca kurulu **ve** Station'da etkin pluginler rail'de görünür; sıra Summary → Pomodoro (etkinse) → etkin pluginler → Tools'dur; etiket tek satır, standart plugin ikonu ve erişilebilir ad/debug selector vardır.
- [x] `Section::Plugin` + ayrı `active_plugin` yönlendirmesi çalışır; seçili plugin için `PluginPage` tembel oluşturulur; üçüncü taraf plugin ilk seçimde bir kez başlar ve `ui` ister; ikinci seçim ikinci süreç başlatmaz.
- [x] Sayfa `markdown`, `list`, `status`, `actions` bloklarını Station host bileşenleriyle çizer; action veya `action` taşıyan list satırı `invoke` gönderir ve dönen görünümü uygular; işlem sırasında ilgili kontroller busy/disabled olur.
- [x] Yükleme, boş görünüm ve hata durumları çizilir; sayfa yalnızca bölüm seçili, pencere etkin ve görünürken saniyede bir `ui` ister, gizlenince durur; `tests/plugin_probe.rs` bunu fixture plugin ile doğrular.

**Verification:**
- [x] `cargo test --locked --test plugin_probe` (23 test geçti)
- [x] `cargo test --locked --test pomodoro_probe` (9 test geçti)
- [x] `cargo build --locked`
- [x] `cargo fmt --all --check`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] Manual check: scratch HOME'da etkin bir fixture plugin'in rail/sayfa davranışını `plugin_probe` ile doğrula.

**Dependencies:** Task 10, Task 11, Task 12.

**Files likely touched:**
- `src/ui/plugins.rs` (new; rail helper + `PluginPage` + renderer)
- `src/ui/window.rs` (rail, `Section::Plugin`, polling hookup)
- `src/ui/mod.rs`
- `tests/plugin_probe.rs`
- `assets/icons/icon-plugin.svg` (standard plugin rail icon)
- `crates/warp-station-core/tests/support/plugin_fixture.rs` (test-only view/action modes)

**Estimated scope:** Medium (6 files; UI-heavy)

## Task 14: Open plugin windows and keep errors and removal lifecycle recoverable

**Description:** Complete the plugin UI lifecycle: optional own-window action,
error/retry after failure/timeout/crash, and package removal/activation changes while
a plugin page is open or processes are running.

**Acceptance criteria:**
- [x] Manifest `window: true` ise sayfa başlığında erişilebilir "Open window" eylemi vardır ve `open_window` ister; değilse görünmez; hata sayfada görünür, ikinci süreç açılmaz.
- [x] Etkinleştirme kapatılınca yönetilen süreç durur, rail/sayfa kalkar; yeniden etkinleştirme rail'i geri getirir, ilk seçime kadar süreç başlatmaz; Installer’ın `off` işlemi süreci temizler, etkinleştirme tercihi korunur.
- [x] Çöken, zaman aşımına uğrayan veya bozuk görünüm döndüren plugin sayfada açık hata + Retry gösterir; Retry tek süreç başlatır/yeniden kullanır, otomatik yeniden başlatma döngüsü yoktur; UI thread bloklanmaz.
- [x] `tests/plugin_probe.rs` open window, hata/retry, deactivate/reactivate, Installer-remove ve tek-instance senaryolarını kapsar; mevcut probe'lar yeşil kalır.

**Verification:**
- [x] `cargo test --locked --test plugin_probe` (36 test geçti)
- [x] `cargo test --locked --test pomodoro_probe` (9 test geçti; tam app suite de geçti)
- [x] `cargo build --locked`
- [x] `cargo fmt --all --check`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] Manual check: fixture plugin ile open_window çağrısını, hata/retry'ı ve Installer-remove sonrası temizliği gözle (plugin_probe fixture'larıyla doğrulandı).

**Dependencies:** Task 13.

**Files likely touched:**
- `src/ui/plugins.rs`
- `src/ui/window.rs`
- `src/store/plugins.rs`
- `tests/plugin_probe.rs`
- `crates/warp-station-core/src/plugin/process.rs`, `plugin/ui.rs` (retirement, strict view parsing)
- `crates/warp-station-core/tests/{plugin_process,plugin_contract}.rs`
- `crates/warp-station-core/tests/support/plugin_fixture.rs` (test modes)
- `src/ui/mod.rs` (probe-visible button names)

**Estimated scope:** Medium (10 files across UI/core/tests; 3 core + 7 app)

## Task 15: Activate first-party Pomodoro as a plugin package with dependency and legacy migration

**Description:** Finish the Pomodoro migration under the new authority model:
`plugin:pomodoro` (installed via Installer with its `app:warp-pomodoro` dependency)
gets its activation switch in Plugins, keeps the rich page/passive behavior, and the
old Suite apps toggle is removed with the legacy preference migrated.

**Acceptance criteria:**
- [x] `plugin:pomodoro` yalnızca kurulu olduğunda Plugins'te görünür; Plugins anahtarı `plugins.enabled.pomodoro` yazar, rail/sayfa/poll'u yönetir; `app:warp-pomodoro` kurulu değilse etkinleştirme açık hatayla engellenir.
- [x] Pomodoro'nun zengin sayfası, pasif seçim davranışı, Start/Pause/Skip/Reset, "Open Pomodoro", kendi penceresi, veri yolu ve pasif plugin süreci V1'deki gibi kalır; rail'de tek giriş vardır.
- [x] Suite apps'tan "Enable Pomodoro" satırı kaldırılır; bölüm açıklaması Notes/SnapIt'i anar; eski `pomodoro.enable_pomodoro` tercihi yeni aktivasyon haritasına taşınır; bu tercih yoksa V1'deki varsayılan açık davranışı korunur (Pomodoro dışındaki yeni plugin paketleri kayıt yoksa pasiftir).
- [x] Installer paket kaldırması/yeniden kurulumu ve Station aktivasyonu arasında tutarlılık; `tests/pomodoro_probe.rs` ve `tests/settings_probe.rs` güncellenmiş haliyle geçer; eski ayar testleri kaldırılmış/eski satır yok.

**Verification:**
- [x] `cargo test --locked --test pomodoro_probe` (15 test geçti)
- [x] `cargo test --locked --test settings_probe` (26 test geçti)
- [x] `cargo test --locked --test plugin_probe` (47 test geçti; tam app suite de geçti)
- [x] `cargo build --locked`
- [x] `cargo fmt --all --check`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] Manual check: scratch HOME'da Pomodoro paketi kurulu/kapalı/etkin durumlarını ve eski ayar geçişini gözle (probe fixture'larıyla doğrulandı).

**Dependencies:** Task 8, Task 11, Task 12, Task 13, Task 14.

**Files likely touched:**
- `src/store/plugins.rs`
- `src/ui/window.rs`
- `src/ui/settings.rs`
- `tests/pomodoro_probe.rs`
- `tests/settings_probe.rs`
- `tests/plugin_probe.rs` (generic rail/rollback interactions)
- `src/ui/plugins.rs`, `crates/warp-station-core/src/settings.rs` (comment-only)

**Estimated scope:** Medium (8 files)

## Checkpoint D: Station experience

- [x] Kurulu + etkin pluginler rail'de görünüyor; canlı sayfa, eylemler, kendi penceresi, hata/retry ve deactivate/remove yaşam döngüsü fixture plugin ile çalışıyor.
- [x] İlk seçimde tek süreç, gizliyken poll durması, Installer değişikliklerinin çalışırken yansıması ve veri/aktivasyon tercihlerinin korunması doğrulanmış.
- [x] Pomodoro birinci taraf plugin paketi bağımlılığı, etkinleştirme, zengin sayfa ve eski ayar geçişiyle çalışıyor; Suite apps'tan eski satır kalkmış; `pomodoro_probe`/`plugin_probe`/`settings_probe` yeşil.
- [ ] İnsan incelemesi: Station deneyimi ve V1 ile uzlaşma onaylanmadan doküman/nihai doğrulamaya geçilmez.

## Phase 5 — Documentation and final verification

## Task 16: Document Installer package commands, plugin delivery and shared package state

**Description:** Update Warp Suite's user and agent documentation for the new package
surface: `packages list/on/off`, sources, dependency and install-mode rules, the
shared `~/.warp/packages.json` contract, plugin package format/publish/suite release,
and the legacy-bundle behavior.

**Acceptance criteria:**
- [x] `tools/warp-installer/README.md` yeni `packages` komutlarını, bayrakları, kaynak seçimini, `on/off` anlamını, bağımlılık/`off` reddini ve close-prompt/`--yes` davranışını örneklerle anlatır.
- [x] `docs/agents/delivery.md` güncel niyet→komut tablosunu, paket kaydı/senkron kurallarını, uygulama kipi sınırlarını ve legacy bundle davranışını içerir; eski "tek kurulum kipi" anlatısı yeni modelle çelişmez.
- [x] `docs/agents/settings-schema.md` `~/.warp/packages.json` sahibi/şekli, kanal manifesti `plugins` alanı, suite paket indeksi ve `local-plugin` kaynak kaydını belgeler; `README.md` (warp-suite) paket/plugin yaşam döngüsü özetini günceller.
- [x] Doküman örnekleri `warp-installer --help` ve gerçek komut/çıktı davranışıyla tutarlıdır; yeni bir GUI/Station Packages ekranı varmış gibi anlatım yapılmaz.

**Verification:**
- [x] `cargo test -p warp-installer` (54 unit + 13 CLI + 42 packages + 31 plugins testi geçti)
- [x] `cargo test -p warpui-kit-platform` (153 test geçti)
- [x] `python3 scripts/meta/version.py check`
- [x] Manual check: dokümanlardaki komutları fixture HOME'da çalıştırıp çıktı/`--help` ile karşılaştır.

**Dependencies:** Task 9, Task 15.

**Files likely touched:**
- `tools/warp-installer/README.md`
- `docs/agents/delivery.md`
- `docs/agents/settings-schema.md`
- `README.md` (warp-suite)

**Estimated scope:** Medium (4 files; docs)

## Task 17: Document Station activation and run the full cross-repo verification

**Description:** Update Station's user and plugin-author documentation for Installer
installation plus Station activation, then run the complete quality gates in both
repos and the end-to-end scratch-HOME smoke.

**Acceptance criteria:**
- [x] Station `README.md` kullanıcıya kurulumun Warp Installer'dan, aktivasyonun Suite apps/Plugins bölümlerinden yapıldığını anlatır; `docs/plugins.md` plugin paketi `requires`/app-backed kuralları, local-plugin davranışı, `~/.warp/packages.json` sınırı ve kurulum/aktivasyon ayrımını güncel anlatır.
- [x] Dokümanlar V1 spec'inden bu delta ile değişen akışları (kurulum sahibi, Remove, paket bağımlılığı, Pomodoro) doğru yansıtır; V1'de kalan yanlış ifadeler düzeltilir.
- [x] İki repoda format, clippy, test ve build kapıları yeşil; kit/engine sürüm satırları suite sürecine göre tutarlı; test sayısı azalmaz, yeni bastırma/stub/atlanan test yoktur.
- [x] Uçtan uca smoke: scratch HOME'da fixture kanal/bundle'dan app + plugin kur, Station'da aktive et, Installer `off` ile kaldır; Pomodoro paketi/bağımlılığı ve eski ayar geçişi; eski Installer komutları; kullanıcı verisi/aktivasyon tercihi korunur.

**Verification:**
- [x] `cargo test -p warp-installer` (140 passed: 54 unit + 13 CLI + 42 packages + 31 plugins)
- [x] `cargo test -p warpui-kit-platform` (153 unit passed; 2 doc-tests passed, 1 pre-existing ignored)
- [x] `cargo clippy -p warp-installer --all-targets -- -D warnings`
- [x] `cargo clippy -p warpui-kit-platform --all-targets -- -D warnings`
- [x] `cargo fmt --all --check` (warp-suite; exit 0)
- [x] `cargo build --locked` ve `cargo test --locked` (warp-station; 688 app tests passed)
- [x] `cargo test --manifest-path crates/warp-station-core/Cargo.toml` (453 passed)
- [x] `cargo test --locked --test plugin_probe --test pomodoro_probe --test settings_probe` (47 + 15 + 26 passed)
- [x] `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo test --locked --test theme_probe --test family_shapes_probe --test palette_probe -- --test-threads=1` (3 + 3 + 12 passed)
- [x] `python3 scripts/version.py check` (Station 0.1.209) ve `python3 scripts/meta/version.py check` (suite 0.2.266, kit 0.2.228, engine 0.2.4)
- [x] Manual check: scratch HOME'da uçtan uca app+plugin kurulum/aktivasyon/kaldırma ve Pomodoro/legacy smoke (Installer CLI smoke + Station headless probe'ları).

**Dependencies:** Task 15, Task 16.

**Files likely touched:**
- `README.md` (warp-station)
- `docs/plugins.md` (warp-station; yeni/güncelleme)

**Estimated scope:** Small (2 files; final verification)

## Checkpoint E: Complete

- [x] `SPEC-installer-packages.md` başarı kriterlerinin tamamı sağlanmış; V1 spec'inin delta ile değişmeyen tüm davranışları korunmuş.
- [x] Her iki repoda test/fmt/clippy/build kapıları yeşil; sürüm satırları tutarlı; test sayısı düşmemiş; yeni bastırma/stub/atlanan test yok.
- [x] Uçtan uca scratch-HOME smoke'u ve manuel kontroller tamamlanmış; dokümantasyon uygulamayla tutarlı.
- [ ] İnsan nihai incelemesi ve planın kapatılması.

> Not: Kullanıcı 2026-12-27'de checkpoint'lerde durulmamasını istedi; incelemeler
> bağımsız subagent'larla ve otomatik kapılarla yapıldı. İnsan nihai incelemesi
> kullanıcıya aittir.
