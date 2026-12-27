# Implementation Plan: Pomodoro Native Plugin

Source spec: [SPEC-pomodoro-native-plugin.md](../SPEC-pomodoro-native-plugin.md) (delta)
Base specs: [SPEC.md](../SPEC.md) — Station Plugin Desteği — V1; [SPEC-installer-packages.md](../SPEC-installer-packages.md)
Task list: [tasks/todo.md](todo.md)
Tarih: 2026-12-27
Durum: uygulama tamamlandı (2026-12-27); tüm kalite kapıları yeşil

## Overview

Pomodoro'yu ayrı `warp-pomodoro` uygulamasından, Station sürecine yüklenen
native bir plugin'e taşıyoruz. Kaynak Station reposunda `plugins/pomodoro`
altına taşınır; paket Installer ile kurulan ayrı bir `plugin:pomodoro`
paketidir. Timer ve durum kütüphanenin içindedir; Station ekranı çalışma
zamanında gelen deklaratif native ekran şemasından kendi kontrolleriyle çizer.
Bu, başka Warp uygulamalarının da kullanabileceği native plugin sözleşmesinin
ilk uygulamasıdır; bu işte yalnızca Pomodoro ve Station uygulanır.

Bu plan önceki `SPEC-installer-packages.md` planının yerini alır; o iş
tamamlanmıştır. Yeni iş iki repoya yayılır: Station (native runtime, ekran,
Pomodoro crate'i, testler) ve Warp Suite (Installer native build/paketleme,
suite/kanal/repo taşıma).

## Current State

- **Station:** V1 plugin altyapısı ve installer-managed paket tüketimi hazır;
  Pomodoro hâlâ app-backed `plugin:pomodoro` + `app:warp-pomodoro` +
  `PomodoroPage` + eski kapı istemcisiyle çalışıyor. `~/.warp/pomodoro` verisi
  kullanılıyor.
- **Warp Suite:** Installer plugin paketlerini `executable` veya app-backed
  `requires` ile paketleyip kanal/suite/paket yaşam döngüsüne sokuyor;
  `suite.toml`'da `[apps.warp-pomodoro]` ve `[plugins.pomodoro]` app-backed
  bağımlılığı var.
- **Warp Pomodoro repo'su:** timer/geçmiş/ayar kodu ve eski uygulama
  pencereleri hâlâ ayrı repoda. Bu iş kaynağı Station'a taşır; eski uygulama
  penceresi/kapısı taşınmaz.
- **Kısıt:** Warp Station repo'sunda `warp-station-core` ayrı paket/lockfile;
  gpui'ye bağımlı olmamalı. Kalite çizgisi `CONSTRAINTS.md` ve iki reponun
  komutlarıyla korunur.

## Architecture Decisions

1. **İki runtime türü, net sınır.** Mevcut süreç plugin'leri (`executable` +
   NDJSON) değişmeden kalır. Native plugin `library` + `abi_version` taşır,
   host sürecine yüklenir ve C ABI (`warp_plugin_abi_version`,
   `warp_plugin_call`, `warp_plugin_free`) ile konuşur. Native plugin'ler
   yalnızca Installer'ın güvenilir suite/kanal paketlerinden gelir; Station'ın
   yerel Add plugin akışı native manifesti reddeder.
2. **Tek örnek + sahipli worker.** Bir plugin id'si için tek yüklü örnek
   vardır. Tüm FFI çağrıları (`init`, `ui`, `invoke`, `tick`, `shutdown`) tek
   worker thread'inde serileştirilir; UI thread'i bloklanmaz. Plugin panic'i
   FFI sınırını geçemez; cevaplar doğrulanmadan ekran/effect uygulanmaz.
3. **İstek/yanıt verisi JSON; effect'ler host'a aittir.** Plugin ekranı ve
   `notify`/`alert` gibi niyetleri veri olarak döndürür; masaüstü bildirimi
   ve uyarı sesi Station'ın `warpui-kit-platform` API'leriyle uygulanır.
   Böylece plugin gpui'ye/kit'e bağlanmaz ve etkiler test edilebilir kalır.
4. **Deklaratif native ekran.** Mevcut dört blok (`markdown`, `list`,
   `status`, `actions`) aynı JSON biçimiyle native ekranda da kullanılır.
   Pomodoro için `display`, `metrics`, `fields`, `switches`, `section`
   blokları eklenir. Mevcut kontroller/kit bileşenleri önce kullanılır; eksik
   olanlar küçük host kontrolleri olarak Station'da yaşar. Süreç plugin
   protokolü dört blokla sınırlı kalır.
5. **Arka plan timer'ı + sayfa görünürlüğünden bağımsız tick.** Etkin native
   plugin'ler yüklenir; host yaklaşık saniyede bir `tick` çağırır. Bu, Pomodoro
   sayfası gizli/odak dışı olsa da sürer; Station kapanınca durur. Sayfa
   açıldığında `ui` çağrılır; tick görünümü önbelleğe alınır, sayfa görünürken
   günceller.
6. **Paket dosyası kilitlemeden sıcak değişim.** Host kütüphaneyi
   `~/.warp/station/plugin-cache/<id>/` altındaki özel kopyadan yükler. Installer
   paketi günceller/kaldırırsa Station eski oturumu kapatıp yeni kopyayı yükler;
   Windows'ta yüklü kütüphane paket dosyasını kilitlemez. Plugin verisi ayrı
   klasördür ve korunur.
7. **Installer app checkout'undan native build.** Suite plugin kaynağına
   `app = "<app>"` + `path` kaynağı eklenir; Pomodoro için
   `app = "warp-station"`, `path = "plugins/pomodoro"`. Installer kaynak
   Cargo paketini (tek `cdylib` hedefi) host platformu için derler; payload
   yalnızca `plugin.json` + kütüphanedir. `[apps.warp-pomodoro]` ve
   `app:warp-pomodoro` bağımlılığı kaldırılır.
8. **Temiz başlangıç, davranış sürekliliği.** Yeni veri
   `~/.warp/station/plugin-data/pomodoro/` altındadır; eski
   `~/.warp/pomodoro` okunmaz/taşınmaz/silinmez. Timer/ayar/geçmiş mantığı eski
   uygulamadan taşınır; süreler, auto-start, Skip/Reset, geçmiş ve gün dönümü
   davranışı korunur. Custom ses/volume, ayrı History ekranı, reduce-motion,
   ring, mini kart/pencere/Open Pomodoro kaldırılır. Bildirim/ses effect'leri
   pencere odağından bağımsızdır.
9. **Kanıtlanmış, iki repoya yayılan teslim.** Native sözleşme gpui'siz
   core'da birim testleriyle; Pomodoro gerçek crate testleriyle; Installer
   fixture native crate ile; Station fixture ve gerçek Pomodoro plugin'i ile
   probe edilir. Test sayısı azalmaz; iki repoda fmt/clippy/test/build ve
   tasarım kapıları çalıştırılır.

## Dependency Graph

```
T1 (core native contract) ──┬──▶ T4 (store/runtime) ──┐
T2 (Pomodoro crate) ────────┤                          ├──▶ T7 (fixture + probes) ──▶ T8 (docs) ──▶ T9 (final gates)
T3 (Installer native) ──────┘                          │
                           T2 + T4 ──▶ T5 (native UI) ──┴──▶ T6 (old page/door cleanup)
```

- **T1** hiçbir şeye bağlı değil; **T2** ABI/spec bilgisiyle paralel yürür.
- **T3** Station'dan bağımsız yürür; fixture native plugin crate'ini test eder.
- **T4** T1'in API'sine, **T5** T1+T4'e, **T6** T5'e bağlıdır.
- **T7** tüm uygulama parçalarını uçtan uca doğrular; **T8** dokümanları
  günceller; **T9** tüm kapıları çalıştırıp kapanışı yapar.

Build sırası: T1, T2, T3 (paralel) → T4 → T5 → T6 (T5 ile birlikte olabilir)
→ T7 → T8 → T9.

## Task List (özet)

Ayrıntılı kabul kriterleri, doğrulama ve dosyalar [tasks/todo.md](todo.md)
içindedir.

### Phase 1 — Contract, crate and packaging foundations
- **T1:** Native plugin manifesti/runtime sözleşmesi: `library`/`abi_version`,
  C ABI yükleyici/worker, JSON zarfı, effect/ekran doğrulaması, private cache,
  paket/aktivasyon görünümü; gpui'siz core ve birim testleri.
- **T2:** `plugins/pomodoro` crate'i: taşınan timer/ayar/geçmiş/state mantığı,
  native ekran/effect üretimi, C ABI export'ları, `plugin.json`, kendi testleri.
- **T3:** Warp Suite Installer: app kaynaklı plugin pin'i, native cdylib build,
  payload/fingerprint, manifest kuralları; `[apps.warp-pomodoro]` ve
  `app:warp-pomodoro` bağımlılığının kaldırılması; testler.

**Checkpoint A:** Core native sözleşmesi testleri, Pomodoro crate testleri ve
Installer testleri yeşil; native paket fixture ile build/publish/kurulum
yapılabiliyor.

### Phase 2 — Station host integration
- **T4:** Store native oturum yaşam döngüsü: etkin native pluginleri yükleme,
  arka plan tick'i, cache kopyası, paket değişimi/hot reload, disable/remove,
  shutdown, aktivasyon/hata durumları, eski adapter'ın kaldırılması.
- **T5:** Native ekran renderer'ı ve host kontrolleri (`display`, `metrics`,
  `fields`, `switches`, `section`); generic native plugin sayfası; alan
  düzenlemesi/busy/hata/Retry; mevcut blokların yeniden kullanımı.
- **T6:** Pomodoro rail/sayfa yönlendirmesi ve temizlik: `PomodoroPage` ile eski
  kapı istemcisinin kaldırılması; generic sayfa/rail bağlantısı; `rail-pomodoro`
  ve `WARP_STATION_PAGE=pomodoro` uyumu; Plugins/Suite apps satırları.

**Checkpoint B:** Station scratch bir native fixture paketini yükleyip ekranı
çiziyor; Pomodoro timer/ekranı çalışıyor; eski özel sayfa/kapı kodu kalmamış;
süreç plugin'leri ve mevcut yüzeyler regresyonsuz.

### Phase 3 — End-to-end verification and close-out
- **T7:** Test fixture native library + Station probe'ları: native giriş,
  kontrol etkileşimleri, tick/effect, aynı gün devamı/yeni gün sıfırı, paket
  güncelleme/kaldırma, hatalar/Retry, local Add reddi; eski testlerin
  güncellenmesi ve test sayısının korunması.
- **T8:** Dokümanlar ve durum: `docs/plugins.md`, README, settings schema,
  installer README/delivery, `SPEC-pomodoro-native-plugin.md` durumu, plan/todo
  kapanışı; eski Pomodoro app/veri yolu referanslarının temizlenmesi.
- **T9:** Final doğrulama: her iki repoda fmt, clippy, test, build, design-token
  ve version kapıları; gerçek native paket build/kurulum smoke; diff ve
  doküman incelemesi; kalan işlerin kapanışı.

## Risks and Mitigations

| Risk | Mitigation |
| --- | --- |
| FFI panics/ABI bellek hataları | Yalnızca C ABI + `#[repr(C)]` buffer; plugin export'larında `catch_unwind`; host yanıtı sahiplik kurallarıyla serbest bırakır; geçersiz yanıt ekran/effect uygulamaz. |
| UI thread'in bloklanması | Tüm FFI çağrıları tek worker'da; tick ve invoke sıralı; UI yalnızca doğrulanmış görünümü kullanır. |
| Windows'ta DLL güncelleme/kaldırma | Kütüphane paket dosyasından değil, `plugin-cache` kopyasından yüklenir; eski oturum shutdown edilip bırakılır; cache temizlenir. |
| Installer'ın app checkout'una bağımlılığı | `app` kaynağı `[apps.<name>]` pinini yeniden kullanır; checkout yoksa net `setup` hatası; alternatif repo checkout'u yoktur. |
| Eski Pomodoro verisinin yanlışlıkla kullanılması | Yeni veri yolu yalnızca `plugin-data/pomodoro`; eski yol hiçbir kodda okunmaz; testler temiz başlangıcı ve dosyalara dokunulmadığını doğrular. |
| Test kapsamının düşmesi / kanıtsız göç | Eski senaryolar güncellenmiş eşdeğerlerle değiştirilir; core, Pomodoro, Installer ve probe testleri ayrı ayrı yeni davranışı kapsar; test sayısı izlenir. |
| Kapsam kayması (ses/history/ring/üçüncü taraf) | Spec'in Out of Scope listesi bağlayıcıdır; yeni özellik istekleri yeni delta gerektirir. |

## Verification Checkpoints

1. **A:** `warp-station-core` native testleri; `plugins/pomodoro` testleri;
   `warp-installer` testleri; native fixture build/publish/kurulum fixture
   testi; iki repoda fmt/clippy (native değişen dosyalar).
2. **B:** Station probe'ları native fixture ile; Pomodoro sayfası/timer'ı,
   arka plan tick'i, effect'ler, hot update/unload, hata/Retry; süreç plugin'i
   regresyonu; eski Pomodoro sayfa/kapı referansı yok.
3. **C (kapanış):** Tüm app + core + installer + kit testleri, fmt, clippy,
   build, design-token, version ve docs kontrolleri; test sayısı azalmaz;
   `SPEC-pomodoro-native-plugin.md` durumu güncel; çalışma ağacı temiz/özet
   raporlanabilir.
