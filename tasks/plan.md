# Implementation Plan: Installer-Managed Packages (Apps + Plugins)

Source spec: [SPEC-installer-packages.md](../SPEC-installer-packages.md) (delta)
Base spec: [SPEC.md](../SPEC.md) — Station Plugin Desteği — V1
Capability map: [spec/capability-map-installer-packages.md](../spec/capability-map-installer-packages.md)
Task list target: [tasks/todo.md](todo.md) — bu repoda harici issue tracker tanımı yok.
Tarih: 2026-12-26
Durum: uygulama tamamlandı (2026-12-27); bağımsız doğrulamalar yeşil, insan nihai incelemesi bekliyor

## Overview

Station plugin V1'in ilk görevi (manifest ve deklaratif görünüm sözleşmesi)
tamamlandı. Bu plan, onaylanan `SPEC-installer-packages.md` delta'sı ile kalan işi
yeniden düzenler:

- Warp Installer, uygulama ve plugin paketlerinin **kurulum/kaldırma** otoritesi
  olur; CLI'da `warp-installer packages list|on|off` ile tüm kaynaklardan paket
  yönetimi sunar.
- Station, paket kaydını okuyarak **gerçek aktivasyonu** mevcut Suite apps ve
  Plugins bölümlerinde yapar; yeni bir Packages bölümü veya GUI eklenmez.
- Plugin'ler tam paket yaşam döngüsüne girer: manifest genişletmesi
  (`requires`, opsiyonel executable), build/package, channel publish, suite
  release, update, install/uninstall; birinci taraf `plugin:pomodoro` paketi
  `app:warp-pomodoro` bağımlılığıyla gelir.
- Station'daki **Add plugin** UI'ı korunur; kurulumu paylaşılan paket katmanı
  üzerinden yapar ve Installer'ın görebildiği `local-plugin` kaydını oluşturur.
  **Remove** Installer'a taşınır.

Çalışma iki repoya yayılır: Warp Installer/kit değişiklikleri `../warp-suite`,
Station tüketimi ve plugin runtime/UI değişiklikleri bu repo.

## Current State

- **Tamamlanan:** Task 1 — `plugin.json` manifesti ve `PluginView` /
  `PluginBlock` sözleşmesi, 15 sözleşme testi (`04d88dc`).
- **Askıya alınan:** V1 planının eski Task 2'si (Station'ın plugin paketlerini
  kendi kopyalayıp kaydetmesi). Delta ile bu sorumluluk paket katmanına geçer;
  eski Task 2 uygulanmayacak.
- **Yeni onaylar:** `SPEC.md`'deki V1 davranışları, delta'da açıkça değiştirilen
  kurulum/aktivasyon/dependency sınırları dışında korunur. Spec'in iki açık
  sorusu onayla birlikte önerilen varsayımlarla kapandı:
  1. Paket indeksi olmayan eski suite bundle'lar toplu davranışı korur.
  2. Plugin paketleri suite kaynakları üzerinden yayınlanır; Station'a yerel
     eklenen plugin otomatik olarak kanala yayınlanmaz.

## Architecture Decisions

1. **Tek paket kaydı, paylaşılan API.** Kurulu paket durumu
   `~/.warp/packages.json` (`schema_version: 1`) dosyasıdır. Tipler, kanonik
   `kind:id` kimlikleri, kaynak/bağımlılık alanları ve atomik/kilitli okuma-yazma
   `warpui-kit-platform` içindeki yeni paket modülünde yaşar. Installer ve Station
   bu API'yi kullanır; başka kod dosyaya doğrudan yazmaz.
2. **Sahiplik ayrımı.** Installer tüm app paketlerini ve Installer üzerinden
   kurulan plugin'leri yazar. Station yalnızca **Add plugin** ile eklenen
   `local-plugin` kaydını aynı API üzerinden yazabilir. Aktivasyon ayarları
   Station'da kalır; Installer aktivasyon durumuna dokunmaz.
3. **Paket işlemleri katmanlı ve test edilebilir.** Kaynak keşfi, katalog,
   `on/off` çözümlemesi, bağımlılık yönetimi ve kuyruk/kayıt güncellemesi
   Installer'ın yeni `packages` modülünde; mevcut kurulum/kaldırma kodu yeniden
   kullanılır. Mevcut Installer komutları da aynı paket durumunu koruyacak şekilde
   bu katmanla uyumlu hale getirilir.
4. **Uygulama kipi kuralları korunur.** Combined suite bundle ile channel/local
   uygulama kurulumları paket düzeyinde karıştırılmaz; plugin paketleri bu
   ayrımdan bağımsızdır. `install --bundle`, `install --local`, `update` ve
   `uninstall` kullanıcı sözleşmelerini korur.
5. **Plugin manifesti genişler, V1 korunur.** `plugin.json` şema sürümü 1 kalır;
   `requires` ve bazı durumlarda opsiyonel `executable` eklenir. Executable yoksa
   `requires` zorunludur; app-backed plugin Station'ın yerleşik adapter'ını
   kullanır (Pomodoro). `plugin.json`/görünüm sözleşmesi Task 1'in üzerine inşa
   edilir.
6. **Plugin paketleri tam yaşam döngüsüne sahiptir.** Suite paket
   yapılandırmasında plugin paketi girdileri olur; build/package, channel
   manifestinin `plugins` bölümü, suite release paket indeksi, `update` ve
   `packages on/off` bu paket türünü kapsar. İlk örnek `plugin:pomodoro` →
   `app:warp-pomodoro` bağımlılığıdır.
7. **Station aktivasyonu mevcut yüzeyde kalır.** Suite apps mevcut uygulama
   aktivasyonudur ve yalnızca kurulu app paketleri için görünür; Plugins bölümü
   kurulu plugin paketlerinden ve `plugins.enabled` haritasından oluşur. Station
   paket kaydını başlangıçta, odak/Ayarlar açılışında ve çalışırken kısa
   periyodik kontrolde yeniler; Installer değişiklikleri yeniden başlatma
   gerektirmez.
8. **Plugin runtime V1'den devralınır.** Tek-instance NDJSON stdio süreç
   protokolü, deklaratif sayfa renderer'ı, kendi pencere/eylem yaşam döngüsü ve
   Pomodoro'nun zengin sayfası V1 planındaki kararlarla aynıdır; değişen, kurulu
   plugin kümesinin paket kaydından ve aktivasyonun Station'dan gelmesidir.
9. **Test ve bağımlılık disiplini.** Yeni runtime/dependency yok; kit ve engine
   sürüm satırları suite sürecine göre yükseltilir. Testler scratch HOME ve yerel
   git/kanal fixture'larıyla çalışır; gerçek kullanıcı `~/.warp`'ı, ağ veya
   gerçek kanal kullanılmaz.

## Dependency Graph

```
Task 1 (done)
   ├──▶ Task 6 ──▶ Task 7 ──▶ Task 8 ──▶ Task 9 ──┐
   └──▶ Task 10 ──────────────────────────────────┤
Task 2 ──▶ Task 3 ──▶ Task 4 ──▶ Task 5 ──────────┼──▶ Task 11 ──▶ Task 12 ──▶ Task 13 ──▶ Task 14 ──▶ Task 15
                                    │             │                                      ▲
                                    └──▶ Task 9 ──┘                                      │
Task 8 ───────────────────────────────────────────────────────────────────────────────────┘
Task 15 ──▶ Task 16 ──▶ Task 17
```

- **Task 2 → 3 → 4 → 5:** paylaşılan kayıt → suite bundle paket indeksi → paket
  kataloğu/listeleme → app paketleri için `on/off` ve eski komut uyumu.
- **Task 1 → 6 → 7 → 8:** manifest genişletmesi → plugin paketi üretimi →
  kanal/suite yayını; **Task 9** bunları paket `on/off`'una bağlar.
  **Task 7** ayrıca Task 2 ve Task 5'teki paket katmanını kullanır.
- **Task 1 → 10:** plugin süreç protokolü (Installer hattından bağımsız).
- **Task 9 + Task 10 + Task 4 → 11:** paket kaydından beslenen aktivasyon;
  **12 → 13 → 14 → 15:** Ayarlar, rail/sayfa, pencere/yaşam döngüsü, Pomodoro.
- **Task 15 → 16 → 17:** dokümantasyon ve uçtan uca doğrulama.

## Task List

Ayrıntılı kabul kriterleri, doğrulama komutları ve dosya listeleri
[tasks/todo.md](todo.md) dosyasındadır. Aşağısı uygulama sırasına göre indekstir.

### Phase 0 — Tamamlanan temel

- **Task 1 (done):** Plugin manifesti ve deklaratif görünüm sözleşmesi
  (bağımlılık: yok; tamamlandı, `04d88dc`).

### Phase 1 — Paket kaydı ve Installer kataloğu

- **Task 2:** `warpui-kit-platform` içinde paylaşılan paket kaydı/kimlik
  sözleşmesini ekle (bağımlılık: yok; 2 dosya).
- **Task 3:** Suite release paket indeksini ve bundle başına paket kaydını ekle
  (bağımlılık: Task 2; 4 dosya).
- **Task 4:** Installer paket kataloğunu ve `packages list` komutunu ekle
  (bağımlılık: Task 2, Task 3; 4 dosya).
- **Task 5:** App paketleri için `packages on/off` ve eski komut/state uyumunu
  uygula (bağımlılık: Task 2, Task 3, Task 4; 5 dosya).

**Checkpoint A — Installer paket temeli:** kit + Installer testleri, fmt/clippy;
app paketleri tüm kaynaklardan listelenip açılıp kapatılabiliyor; mevcut Installer
komutları ve durum dosyaları tutarlı; insan incelemesi.

### Phase 2 — Plugin paketleri ve tam yaşam döngüsü

- **Task 6:** `plugin.json` sözleşmesine `requires` ve app-backed plugin desteği
  ekle (bağımlılık: Task 1; 3 dosya).
- **Task 7:** Suite'te plugin paket kaynaklarını, build/package hattını ve
  `plugin:pomodoro` bağımlılık tanımını ekle (bağımlılık: Task 2, Task 5,
  Task 6; 5 dosya).
- **Task 8:** Plugin paketlerini channel publish, suite release ve güncelleme
  hattına ekle (bağımlılık: Task 3, Task 7; 5 dosya).
- **Task 9:** Plugin paketlerini `packages on/off` ile bağımlılıkları ve
  `local-plugin` kaynaklarıyla kur/kaldır (bağımlılık: Task 4, Task 5, Task 6,
  Task 7, Task 8; 5 dosya).

**Checkpoint B — Plugin paket yaşam döngüsü:** plugin paketleri
build/publish/suite/update/install/uninstall hattından geçiyor; app bağımlılığı ve
`local-plugin` kaynak kaydı çalışıyor; eski app komutları regresyonsuz; insan
incelemesi.

### Phase 3 — Station aktivasyonu ve runtime çekirdeği

- **Task 10:** Plugin süreç oturumlarını ve NDJSON stdio protokolünü uygula
  (bağımlılık: Task 1; 3 dosya).
- **Task 11:** Paket kaydından beslenen plugin durumu, aktivasyon haritası ve
  canlı yenilemeyi Station çekirdeğine bağla (bağımlılık: Task 2, Task 4,
  Task 9, Task 10; 4 dosya).
- **Task 12:** Ayarlar'da Plugin aktivasyonunu, Add plugin'in paket katmanına
  bağlanmasını ve Suite apps kurulu-paket kapılamasını uygula (bağımlılık:
  Task 9, Task 11; 4 dosya).

**Checkpoint C — Aktivasyon çekirdeği:** Station kurulu paketleri okuyor,
aktivasyon haritasını yönetiyor; Add plugin paket katmanı üzerinden kurup
etkinleştiriyor; Remove Installer'a taşınmış; çalışırken değişiklik yansıyor;
insan incelemesi.

### Phase 4 — Plugin arayüzü ve Pomodoro

- **Task 13:** Etkin pluginleri rail'de göster ve canlı gömülü plugin sayfasını
  çiz (bağımlılık: Task 10, Task 11, Task 12; 5 dosya).
- **Task 14:** Plugin'in kendi penceresini, hata/retry ve aktivasyon/kaldırma
  yaşam döngüsünü tamamla (bağımlılık: Task 13; 4 dosya).
- **Task 15:** Pomodoro'yu birinci taraf plugin paketi aktivasyonu ve eski ayar
  geçişiyle Station'a bağla (bağımlılık: Task 8, Task 11, Task 12, Task 13,
  Task 14; 5 dosya).

**Checkpoint D — Station deneyimi:** kurulu+aktif plugin rail/sayfa/pencere
davranışı çalışıyor; Pomodoro bağımlılığı ve geçişi tamam; tüm plugin/UI
probe'ları yeşil; insan incelemesi.

### Phase 5 — Dokümantasyon ve nihai doğrulama

- **Task 16:** Installer paket komutlarını, plugin yayın hattını ve paylaşılan
  paket durumunu belgele (bağımlılık: Task 9, Task 15; 4 dosya).
- **Task 17:** Station aktivasyon dokümanlarını güncelle ve iki repoda uçtan uca
  nihai doğrulamayı tamamla (bağımlılık: Task 15, Task 16; 2 dosya).

**Checkpoint E — Tamam:** her iki repoda tüm test/fmt/clippy/build kapıları;
migration ve uyumluluk; kullanıcı akışıyla uçtan uca smoke; insan nihai
incelemesi.

## Mapping from the paused V1 plan

| Eski V1 görevi | Bu plandaki karşılığı |
| --- | --- |
| Task 1 — manifest/view contract | **Task 1 (done)** |
| Task 2 — Station-owned plugin registry/install | Kaldırıldı; **Tasks 2–5, 9, 11, 12** paket katmanına devreder |
| Task 3 — process sessions/protocol | **Task 10** |
| Task 4 — Settings plugin management | **Task 12** (+ Task 15 Pomodoro satırı) |
| Task 5 — rail + live plugin page | **Task 13** |
| Task 6 — own window/lifecycle/errors | **Task 14** |
| Task 7 — Pomodoro built-in rail route | **Task 15** (+ Task 8 paket) |
| Task 8 — Pomodoro Settings migration | **Task 15** |
| Task 9 — docs + full verification | **Tasks 16–17** |

## Risks and Mitigations

| Risk | Etki | Azaltma |
| --- | --- | --- |
| Paket kaydı ile eski Installer durum dosyaları tutarsız kalır | Yüksek | `warpui-kit-platform` paket API'si tek yazma yolu; migration ve eski komut uyumu Task 5'te test edilir; legacy bundle davranışı açıkça ayrılır. |
| Eski Installer komutları veya uygulama kurulum kipleri bozulur | Yüksek | Planlı uyumluluk testleri; eski komutların paket kaydını güncellemesi; bundle/local/channel davranışları için regresyon testleri. |
| Station kaldırılan/aktive edilen paketi yanlış anda kullanır veya yetim süreç bırakır | Yüksek | Paket durumu değişiminde runtime'ı temizleme; Installer'ın çalışan süreçleri kapatma sözleşmesi; kilitli/atomik kayıt; testlerde PID/çağrı sayımı. |
| Plugin app bağımlılığı veya döngüsü eksik çözülür | Yüksek | `requires` doğrulaması; Installer bağımlılık sırası ve döngü reddi; `off` sırasında bağımlı kontrolü; Pomodoro → `app:warp-pomodoro` testi. |
| Suite bundle'ların tekil kaldırılması dosya sahipliğini bozar | Orta | Paket indeksinde dosya sahipliği; ortak bundle dosyaları sahipsiz kalır; `uninstall --bundle` yolu korunur; eski indekssiz bundle'lar toplu kalır. |
| Plugin manifest genişletmesi V1 testleriyle çelişir | Orta | `requires` + opsiyonel executable kurallarını ayrı Task 6'da test etmek; Task 1 testlerini bilinçli güncellemek; station adapter yokluğunda açık hata. |
| Cross-repo kit/engine sürüm uyumsuzluğu | Orta | Kit paket modülü sürümlenir; Station pinini günceller; engine sürüm hattı yükseltilir; iki reponun testleri Checkpoint'lerde birlikte çalışır. |
| `warpui-kit-platform` değişikliği Station'ın mevcut kit pinini kırar | Orta | Kit sürüm/pin güncellemesi Task 2/11 akışında; sözleşme testleri; yeni alanlar geriye dönük uyumlu. |
| Testler gerçek kanal/HOME'a dokunur veya yavaşlar | Orta | Tüm fixture'lar scratch HOME + yerel git; gerçek ağ yok; ağır süreç testleri hedefli; Checkpoint'lerde süre izlenir. |
| Kapsam Installer GUI'sine veya yeni bir Station Packages ekranına kayar | Orta | Spec'te açıkça yasak; tasarım incelemelerinde bu sınırı kontrol et; yeni GUI/ekran "Ask first". |

## Parallelization Opportunities

- **Task 6 (manifest genişletmesi)** ve **Task 10 (plugin süreç protokolü)**
  yalnızca Task 1'e bağlıdır; installer hattı Task 2–5 ilerlerken farklı
  dosyalarda paralel yürüyebilir (farklı repolar/`warp-station-core`).
- Task 2→3→4→5 ve Task 7→8→9 sıralıdır: aynı `engine/packages.rs` /
  `engine/cli.rs` / `engine/install.rs` yüzeylerine dokunurlar.
- Task 11→12→13→14→15 sıralıdır: Store, Settings, rail/page ve Pomodoro
  yüzeyleri birbirine bağlıdır. Dokümantasyon taslakları Task 15'ten önce
  başlayabilir; nihai doğrulama Task 17'dedir.

## Open Questions

Yok — `SPEC-installer-packages.md` onaylandı; iki açık soru önerilen
varsayımlarla kapatıldı. Bu planda uygulama sırasında yeni bir ürün kararı
gerekirse önce spec güncellenir.
