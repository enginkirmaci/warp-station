# Implementation Plan: Station Plugin Desteği — V1

Source spec: [SPEC.md](../SPEC.md)
Capability map: [spec/capability-map.md](../spec/capability-map.md)
Task list target: [tasks/todo.md](todo.md) — bu repoda harici issue tracker tanımı yok; ayrıntılı görevler bu dosyada.
Tarih: 2026-12-26
Durum: onaylandı (2026-12-26); uygulama devam ediyor

## Overview

Station'a yerel plugin paketlerini ekleme, sol rail'de gösterme, deklaratif host
bileşenleriyle canlı sayfa çizme ve plugin süreçlerinin tek-instance yaşam
döngüsünü yönetme yeteneği getiriyoruz. Pomodoro ilk birinci taraf plugin olarak
mevcut zengin sayfasını ve pasif davranışını koruyarak plugin yönetimine taşınacak;
SnapIt Tools'ta kalacak. İş, çekirdek sözleşme + kayıt + süreç oturumu → Ayarlar
yönetimi → rail/canlı sayfa → Pomodoro göçü → dokümantasyon sırasıyla ilerler.

## Architecture Decisions

1. **Başsız `PluginService` çekirdek crate'te, tek sahip Store'da.** Manifest/UI
   doğrulaması, kurulu kopya kaydı, ayarlar ve süreç oturumları
   `warp-station-core/src/plugin/` altında, gpui'siz yaşar. Uygulama tarafında
   `Store` tek bir `Arc<PluginService>` taşır; Ayarlar, rail ve plugin sayfaları
   aynı katalog ve süreç otoritesini kullanır. Tek-instance ve durdurma kuralları
   tek yerde kalır, headless test edilebilir.
2. **Plugin UI ve süreç G/Ç'si UI thread'ini bloklamaz.** Sayfa istekleri ve
   Ayarlar'daki ekleme/kopyalama arka plan executor'ında çalışır; servis çağrıları
   bloklayıcıdır. Süreç başına bir okuyucu thread + kanal/zaman aşımı kullanılır;
   istekler plugin başına sıralanır, kayıt kilidi G/Ç sırasında tutulmaz.
3. **Ayarlar yazımı ayar servisinin tek geçişidir; plugin aksiyonları toplu
   `SettingsPage::save` yolundan geçmez.** Yeni `plugins` bölümü (installed sıra +
   enabled haritası) `SettingsService::update` ile yazılır. Pomodoro için yeni
   haritada kayıt yoksa eski `pomodoro.enable_pomodoro` değeri kullanılır; ilk
   plugin anahtarı değişimi yeni haritaya açık değer yazar. Böylece eski kullanıcı
   tercihi korunur ve genel ayar kaydı plugin durumunu ezmez.
4. **Süreç protokolü: stdio üzerinden NDJSON, süreç başına tek oturum.** Manifest
   executable'ı ilk `ui`/`invoke`/`open_window` isteğinde başlar; stdin/stdout
   hattı protokole ayrılmıştır, stderr loglanır. `window: false` ise `open_window`
   hiç çağrılmaz. Durdurma stdin'i kapatır, kısa beklenti sonrası gerekirse
   terminate eder; Windows'ta mevcut `process::hide_console` kullanılır.
5. **Deklaratif UI kapalı bir allowlist'tir.** `PluginBlock` tipli serde enum'u
   (`markdown`, `list`, `status`, `actions`) olarak çözülür; bilinmeyen blok veya
   eksik alan yanıtın tamamını geçersiz kılar. Station widget'ı, temayı ve
   erişilebilirliği kendi bileşenleriyle çizer; plugin kodu veya serbest HTML/JS
   yoktur. Sayfa yalnızca bölüm seçili, pencere etkin ve görünürken saniyede bir
   tazelenir; mevcut Pomodoro pencere-gözlemci deseni genişletilir.
6. **Rail yönlendirmesi `Section`'ı Copy kalacak şekilde genişletilir.** Mevcut
   `Section` enum'una `Plugin` eklenir, seçili plugin id'si ayrı bir
   `active_plugin: Option<String>` alanında tutulur. Böylece mevcut `Section`
   eşleştirmeleri ve `pomodoro_page` entity'si korunur. Genel `PluginPage` entity'leri
   plugin id'sine göre tembel oluşturulur; Pomodoro'nun zengin sayfası Task 7'de
   özel sayfa olarak aynı rail kataloğu üzerinden açılır.
7. **Test fixture'ı test-özel bir çalıştırılabilir dosyadır; ürün binary'si
   taşımaz.** Fixture, test binary'sini plugin modunda yeniden çalıştıran platform
   sarmalayıcı/`current_exe` deseniyle üretilir (mevcut suite probe'larındaki
   yaklaşım). Tüm probe'lar scratch HOME kullanır; gerçek `warp-pomodoro` veya ağ
   başlatılmaz.
8. **Yeni crate/dependency yok.** Mevcut `serde`/`serde_json`, `std::process`,
   `tempfile` (dev) ve GPUI `prompt_for_paths` yeterlidir. `warp-station-core`
   gpui'ye bağımlı kalmaz; UI mevcut `theme`, `shell` ve kit bileşenlerini kullanır.
9. **Güvenlik yaklaşımı ürün kararıdır:** kullanıcı eklediyse plugin kendi
   yetkileriyle çalışır; ek onay/izin/sandbox yoktur. Doğrulama paket bütünlüğü
   içindir, güvenlik sınırı değildir.

## Dependency Graph

```
Task 1 ──▶ Task 2
Task 2 ──▶ Task 3
Task 2 ──▶ Task 4
Task 3, Task 4 ──▶ Task 5 ──▶ Task 6 ──▶ Task 7 ──▶ Task 8 ──▶ Task 9
Task 4 ───────────────────────────────────────────────▶ Task 8
```

- **Task 1 → 2 → 3:** sözleşme → kayıt/kurulum → süreç oturumu. Yüksek riskli süreç
  davranışı (Task 3) UI'dan önce doğrulanır.
- **Task 2 → 4:** Store servis bağlantısı ve Ayarlar yönetimi.
- **Task 3 + 4 → 5 → 6:** ilk uçtan uca plugin deneyimi (rail, canlı sayfa,
  eylemler, kendi penceresi, yaşam döngüsü).
- **Task 5 + 6 + 4 → 7 → 8:** Pomodoro'nun birinci taraf plugin olarak taşınması.
- **Task 9:** tüm sözleşme ve davranış oturduktan sonra doküman ve nihai kapılar.

## Task List

Ayrıntılı kabul kriterleri, doğrulama komutları ve dosya listeleri
[tasks/todo.md](todo.md) dosyasındadır. Aşağısı uygulama sırasına göre indekstir.

### Phase 1 — Headless foundation and process runtime

- **Task 1:** Plugin manifest ve deklaratif görünüm sözleşmesini çekirdekte tanımla
  (bağımlılık: yok; Medium, 4 dosya).
- **Task 2:** Yerel plugin paketlerini kur, kopyala ve plugin kaydını ayarlara yaz
  (bağımlılık: Task 1; Medium, 4 dosya).
- **Task 3:** Tek-instance NDJSON plugin süreç oturumlarını çalıştır
  (bağımlılık: Task 1, Task 2; Medium, 4 dosya; yüksek risk).

**Checkpoint A — Headless temel:** çekirdek sözleşme, kurulum ve süreç testleri
yeşil; uygulama derleniyor; süreç başına tek instance ve temiz durdurma
doğrulanmış; insan incelemesi sonrası UI işlerine geçilir.

### Phase 2 — Plugin management and live plugin experience

- **Task 4:** Store plugin servis bağlantısını ve Ayarlar → Plugins yönetimini ekle
  (bağımlılık: Task 2; Medium, 4 dosya).
- **Task 5:** Etkin pluginleri rail'de göster ve canlı gömülü plugin sayfasını çiz
  (bağımlılık: Task 3, Task 4; Medium, 5 dosya).
- **Task 6:** Plugin'in kendi penceresini, hata/retry ve disable/remove yaşam
  döngüsünü tamamla (bağımlılık: Task 5; Medium, 4 dosya).

**Checkpoint B — Yerel plugin uçtan uca:** Ayarlar'dan ekleme, rail girişi, canlı
sayfa, eylem, pencere, hata/retry, disable/remove ve Repos fallback'i probe'larla
kanıtlanmış; tek instance ve yetim süreç yok; insan incelemesi sonrası Pomodoro
göçüne geçilir.

### Phase 3 — Pomodoro migration and documentation

- **Task 7:** Pomodoro'yu birinci taraf plugin olarak kaydet ve plugin rail'ine bağla
  (bağımlılık: Task 4, Task 5, Task 6; Medium, 4 dosya).
- **Task 8:** Pomodoro yönetimini Plugins bölümüne taşı ve Suite apps anahtarını
  kaldır (bağımlılık: Task 4, Task 7; Medium, 4 dosya).
- **Task 9:** Plugin yazar rehberini ve ayar şeması dokümanını yaz; nihai V1
  doğrulamasını tamamla (bağımlılık: Task 1–8; Medium, 3 dosya).

**Checkpoint C — Tamam:** tüm V1 başarı kriterleri ve kalite kapıları yeşil;
Pomodoro eski tercihle uyumlu; SnapIt/Notes regresyonsuz; dokümantasyon güncel;
insan nihai incelemesi.

## Risks and Mitigations

| Risk | Etki | Azaltma |
| --- | --- | --- |
| Plugin süreç G/Ç'si UI'ı bloklar veya kilitlenir | Yüksek | Tüm çağrılar arka plan executor'ında; süreç başına okuyucu thread + kanal + sınırlı süre; istekler plugin başına serileştirilir, kayıt kilidi G/Ç sırasında tutulmaz. Task 3'te slow/timeout fixture testleri. |
| Tek-instance kuralı delinir veya yetim/asılı süreç kalır | Yüksek | Süreç sahipliği tek serviste; eşzamanlı ilk isteklerde tek spawn garantisi; disable/remove/drop'ta stdin kapatma + süreç sonlandırma; testlerde PID/çağrı sayımı. |
| Pomodoro göçü mevcut davranışı veya eski tercihi bozar | Yüksek | `PomodoroPage` renderer'ı değişmez; eski ayar yeni haritada kayıt yokken geri dönüş sağlar; `pomodoro_probe` senaryoları ve eski kapalı ayar durumu ayrı test edilir. |
| SettingsPage toplu `save` yazımı plugin durumunu ezer | Orta | Plugin switch/add/remove işlemleri yalnızca `PluginService`/`SettingsService::update` yoluyla yazılır; toplu ayar kaydı `plugins` alanına dokunmaz; testlerde toggle sonrası ayar dosyası ve rail birlikte doğrulanır. |
| Deklaratif görünüm doğrulaması atlanır veya keyfi UI sızar | Orta | `PluginBlock` kapalı enum; bilinmeyen tür/eksik alan reddedilir; tüm bloklar harici fixture ile test edilir; Markdown dışında ham içerik render edilmez. |
| `window.rs` dinamik bölüm geçişi mevcut rail/poll testlerini kırar | Orta | `Section` Copy kalır + ayrı `active_plugin`; Pomodoro selector'ları ve env hook korunur; Task 5'ten sonra mevcut `pomodoro_probe` regresyonu çalıştırılır. |
| Fixture plugin testleri platforma özgü kırılgan olur veya yavaşlar | Orta | Test binary'sini yeniden çalıştıran hafif sarmalayıcı; üretim binary'si eklenmez; platform farkları için Task 3'te erken doğrulama; süre bütçesi checkpoint'lerde izlenir. |
| Plugin servis/catalog yarışları (ekleme/kapatma vs. sayfa istekleri) | Orta | Tüm mutasyonlar servis içinden sıralı; UI katalogu her çizimde/store bildirimiyle okur; eşzamanlı ilk seçim/istek testi. |
| Ortak suite ayar sözleşmesi dokümanı bu reponun dışında kalır | Düşük | Task 9'da `warp-suite/docs/agents/settings-schema.md` güncellenir; ayrı repo kuralı gerekiyorsa Open Questions'a bakılır. |
| Windows'ta süreç başlatma/konsol gizleme yeterince test edilmez | Orta | `hide_console` paylaşımı; fixture ve manifest platform eşlemesi testleri; mevcut CI Windows kapsamı yoksa risk/onay için Open Questions'a bakılır. |

## Parallelization Opportunities

- **Task 2 tamamlandıktan sonra Task 3 ve Task 4 paralel yürüyebilir** (farklı yazma
  alanları: Task 3 çekirdek süreç/`plugin/registry.rs`; Task 4 uygulama
  `src/store`, `src/ui/settings.rs`). Bunun için Task 2 sonundaki servis API'si
  dondurulmalı; iki ajan da `plugin` servis imzasını değiştirecekse koordine
  etmelidir. Sıralı plan yine birincil yoldur.
- Task 5'ten sonra doküman taslağı (`docs/plugins.md`, README) paralel yazılabilir;
  ancak nihai doğrulama Task 8'den sonra yapılır.
- Diğer tüm kod görevleri sıralıdır: Task 5–6 aynı UI dosyalarına, Task 7–8 aynı
  Store/Ayarlar yüzeylerine dokunur.

## Open Questions

1. **Suite ayar sözleşmesi dokümanı:** `warp-suite/docs/agents/settings-schema.md`
   ayrı bir repoda. Task 9'daki güncelleme bu değişiklikle birlikte mi yapılmalı,
   yoksa suite dokümanı için ayrı bir takip işi mi açılmalı?
2. **Windows doğrulaması:** Mevcut `.github/workflows/ci.yml` çağrısı Windows job'ını
   açmıyor. Plugin süreç/fixture davranışını Windows'ta da otomatik doğrulamak
   için CI değişikliği (pahalı/kapsam dışı olabilir) isteniyor mu, yoksa yerel
   Windows testi yeterli mi? (CI değişikliği spec gereği "önce sor" sınıfındadır.)
