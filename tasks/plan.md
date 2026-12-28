# Implementation Plan: Tools Plugin'leri

Source spec: [SPEC-tools-plugins.md](../SPEC-tools-plugins.md) (delta)
Capability map: [spec/capability-map-tools-plugins.md](../spec/capability-map-tools-plugins.md)
Base specs: [SPEC.md](../SPEC.md), [SPEC-installer-packages.md](../SPEC-installer-packages.md), [SPEC-pomodoro-native-plugin.md](../SPEC-pomodoro-native-plugin.md)
Task list: [tasks/todo.md](todo.md)
Tarih: 2026-12-27
Durum: tamamlandı (2026-12-27)

## Overview

Tools bölümündeki beş yerleşik aracı — Formatters, Clipboard Password, NuGet
Package Manager, SnapIt, Keep Awake — Station sürecine yüklenen birinci taraf
native kütüphane plugin'lerine taşıyoruz. Her araç `plugins/<id>` altında kendi
Cargo paketi, lockfile'ı ve `plugin.json` manifestiyle yaşar; Installer bunları
`app = "warp-station"` kaynağından derleyip paketler. Tools bölümü korunur ve
etkin tool plugin'lerini eski sırayla listeler; sayfalar generic native ekran
renderer'ıyla çizilir. Davranışlar kayıpsız korunur: bunun için native ekran
sözlüğüne `header_actions`, `inputs`, `choices`, `gallery`, `diagram`, `log`,
`rows` ve `toast`, `hotkey` effect'leri; manifest'e `surface`, `platforms` ve
yeni rezerve id'ler eklenir. Eski ayarlar fallback + bir defalık tohumlama ile
taşınır; açık `plugins.enabled.<id>` her zaman kazanır ve taze kurulumda beş
araç da etkindir.

Bu plan, tamamlanmış Pomodoro native plugin planının yerini alır. İş iki repoya
yayılır: `warp-station` (core sözleşmesi, host, beş plugin crate'i, testler) ve
`warp-suite` (Installer `platforms` desteği, `suite.toml` girdileri, paketleme).

## Current State

- **Station:** native runtime (ABI 1, worker, private cache, deklaratif ekran,
  arka plan tick, hata + Retry) ve Pomodoro plugin'i hazır. Tools bölümü hâlâ
  sabit `Tool` enum'u ve beş yerleşik GPUI sayfasıdır; NuGet servisi net
  thread'de, Clipboard Password hotkey'i host'ta okuma/kopyalama yapar, SnapIt
  ve Keep Awake yardımcıları core'da ve `main.rs` açılış bloklarındadır.
- **Core:** native ekran dokuz blok ve iki effect tanır; `invoke` değeri
  null/sayı/bool'dür; manifestte `surface`/`platforms` yoktur; yalnızca
  `pomodoro` rezerve id'dir.
- **Warp Suite:** Installer app checkout'undan native plugin derleyip paketler,
  kanal/suite/`packages` akışını yürütür; `suite.toml`'da yalnızca
  `[plugins.pomodoro]` vardır; plugin manifestinde `platforms` kavramı yoktur.
- **Kısıt:** `warp-station-core` gpui'siz kalır; plugin crate'leri gpui/kit/host
  binary bağımsız ve kendi lockfile'lıdır; kalite çizgisi `CONSTRAINTS.md` ve
  iki reponun komutlarıyla korunur.

## Architecture Decisions

1. **ABI 1 sabit, sözlük genişler.** Yeni C sembolü veya ABI 2 yok. Yeni bloklar,
   `header_actions` ve effect'ler kapalı JSON sözlüğüne eklenir; eski ekranlar
   (Pomodoro) geçerli kalır. `invoke`'a eklenen `inputs` haritası yalnız ekranı
   `inputs` içeren plugin'lere gönderilir; eski plugin'lerin sıkı ayrıştırması
   etkilenmez.
2. **Platform işi plugin'de, UI/kısayol host'ta.** Spec onayındaki rafinasyon:
   pano yazımı, NuGet `dotnet`/izleyici, SnapIt motoru ve layout/sürüm okuma,
   Keep Awake'in `SetThreadExecutionState` çağrısı plugin crate'lerindedir
   (trusted native kütüphane). Böylece başarısızlık plugin'in ekranına doğru
   yansır. Host yeni blokları çizer; `toast`'ı uygular; `hotkey` ile
   Ctrl+Shift+V kollamasını ve `--copy-clipboard-password` ping yolunu yönetir.
3. **Veri tek sahipli.** Her plugin ayarı `~/.warp/station/plugin-data/<id>/settings.json`
   içindedir. Host, plugin ilk kez etkinleşirken eski Station ayarlarından bir
   defalık atomik tohum yazar ve tükettiği veri alanlarını temizler; plugin
   sonrasında yalnız kendi dosyasını okur/yazar. Eski bölümler `pomodoro` gibi
   opsiyonel legacy `Option<T>` alanlardır: mevcut dosyada kalır, temiz dosyaya
   yazılmaz, bilinmeyen alanlar korunur.
4. **Etkinleştirme önceliği.** `plugins.enabled.<id>` > mevcut dosyadaki eski
   etkinleştirme anahtarı (`clipboard_password.enable_clipboard_password`,
   `nuget_local.enable_nuget`) > beş araç için varsayılan etkin. Pomodoro kuralı
   değişmez.
5. **Tools bir kabuk, plugin'ler içerik.** Tools rail girişi ve `tool-page`
   selector'ı kalır; sol liste etkin `surface: "tools"` plugin'leridir (birinci
   taraf sırası korunur). Tool plugin'leri rail'e eklenmez. Sayfa entity'leri
   seçim değişiminde korunur; native sayfa seçilince `ui` istenir. Eski dinamik
   ipuçları sayfadaki `status` bloğuna taşınır.
6. **Eski yüzey önce kaldırılır, sonra veri taşınır.** Yeni renderer ve effect
   altyapısı eski sayfalar dururken eklenir; ardından Tools kabuğu geçişi eski
   beş sayfayı ve Settings satırlarını kaldırır, eski backend kodu temizlenir.
   Eski ayar bölümlerinin `Option<T>` legacy alanlarına dönüşümü ve tohumlama,
   tüketici kod tamamen kalktıktan sonra yapılır.
7. **İki repoda ayrı paketler.** Her plugin kendi Cargo paketi/lockfile'ıdır
   (`plugins/` `scripts/version.py` dışındadır); Installer `platforms`
   alanını uygulamalardaki `linux_skip`/`windows_skip` eşdeğeri olarak işler.
   SnapIt/Keep Awake yalnız Windows'ta derlenir/paketlenir; Linux suite/kanal
   üç paket taşır.

## Dependency Graph

```
T1 ──┬──▶ T9 (suite entry) ──┐
     │                        │
     ├──▶ T14 (ayar/tohum) ───┼──▶ T17 (final kapılar)
     │                        │
T2 ──┼──▶ T4..T8 (uzun plugin'ler) ──┼──▶ T11 (Tools kabuğu + UI cutover) ──▶ T13 (backend temizliği) ──▶ T14
     │                        │                                          │
     └──▶ T10 (renderer) ────┘                                          ├──▶ T15 (probe'lar) ──▶ T17
T3 ──▶ T9                     T11 ──▶ T12 (toast/hotkey) ────────────────┘    T16 (dokümanlar) ──▶ T17
```

Okuma kolaylığı için sıra: `T1, T2, T3` → `T4..T8` → `T9, T10` → `T11` →
`T12` → `T13` → `T14` → `T15, T16` → `T17`.

- T1, T2, T3 birbirinden bağımsız ve paralel yürüyebilir.
- T4–T8 yalnız T2 sözleşmesine bağlıdır ve birbirinden bağımsızdır (ayrı
  dizinler, ayrı lockfile'lar). T9, T4–T8 ve T3'ten sonra gelir.
- T10 yalnız T2'ye; T11 T1, T4–T8 ve T10'a bağlıdır. T12 T11'den, T13 T11/T12'den,
  T14 T1/T11/T13'ten sonra gelir (`src/store/plugins.rs`, `src/ui/settings.rs`
  çevresindeki ortak yüzey nedeniyle bu beş görev sıralıdır).
- T15 sağlamlaştırma, T16 doküman geçişi T14'ten sonra; T17 her şeyden sonra
  (T9'un suite/kanal smoke'u T17'de tekrar doğrulanır).

## Task List (özet)

Ayrıntılı kabul kriterleri, doğrulama ve dosyalar [tasks/todo.md](todo.md)
içindedir.

### Phase 1 — Sözleşme ve paketleme temeli
- **T1:** Core manifest: `surface`, `platforms`, rezerve id'ler, platform-dışı
  aktivasyon engeli ve local Add reddi.
- **T2:** Core native ekran/protokol: `header_actions`, `inputs`, `choices`,
  `gallery`, `diagram`, `log`, `rows`; `toast`, `hotkey` effect'leri;
  `NativeActionValue::Text`; opsiyonel `inputs` haritası; sıkı doğrulama.
- **T3:** Installer `platforms` desteği: desteklenmeyen platformda build/publish
  atlama, açık `build --plugin` hatası, `packages` görünürlüğü.

**Checkpoint A:** core ve Installer testleri/clippy/fmt yeşil; eski manifest,
ekran ve süreç plugin'i testleri regresyonsuz.

### Phase 2 — Beş tool plugin crate'i
- **T4:** `plugins/formatters` (Base64/case, modlar, geçmiş, kopyalama, ekran).
- **T5:** `plugins/clipboard-password` (şifreli saklama, maskeli giriş, iki
  adımlı clear, pano yazımı, hotkey aksiyonu).
- **T6:** `plugins/nuget-local` (ayar, izleyici worker'ı, `dotnet` çağrıları,
  kopyalama/önbellek temizliği, günlük, ekran).
- **T7:** `plugins/snapit` (layout okuma, galeri/şema, motor süreci, sürüm
  satırı, auto-start; Windows-only).
- **T8:** `plugins/keep-awake` (uyanık tutma FFI'si, ayar, ekran; Windows-only).

**Checkpoint B:** beş crate'in test/clippy/fmt'si geçer; manifest JSON'ları
geçerli ve spec'teki paket kimlikleriyle uyumludur.

### Phase 3 — Suite wiring, renderer ve Tools geçişi
- **T9:** `[plugins.<id>]` girdileri, Installer native build/publish/`packages`
  smoke'u (beş paket; Linux'ta üçü).
- **T10:** Native sayfa renderer'ı: yeni bloklar, `header_actions`, metin/gizli
  alanların düzenleme/eşitleme kuralları, `invoke` `inputs` haritasının
  toplanması ve store/session'a taşınması.
- **T11:** Tools kabuğu: etkin tool plugin listesi, eski sıra, seçim/fallback,
  sayfa önbelleği, `ui` isteği, boş durum, `WARP_STATION_TOOLS_OPEN` eşlemesi;
  eski beş yerleşik sayfanın ve Settings'teki iki satırın kaldırılması.
- **T12:** `toast` effect'inin actor'dan Store'a güvenli iletimi; `hotkey`
  kollama/çözme yaşam döngüsü; Ctrl+Shift+V tetiğinin plugin aksiyonuna
  yönlendirilmesi ve `--copy-clipboard-password` ping yolunun korunması.
- **T13:** Eski backend temizliği: `warp-station-core::{nuget,keepawake,snapit}`
  modülleri, store NuGet durumu/metotları, net komut/olayları, eski hotkey
  kopya kodu ve `main.rs` açılış blokları; kalan bağlantıların düzeltilmesi.
- **T14:** Station ayarları: legacy `Option<T>` bölümler, etkinleştirme
  fallback'i/varsayılanları, bir defalık tohumlama ve temizleme, testler.

**Checkpoint C (T9–T10):** beş paket Installer ile derlenip kurulabiliyor;
scratch paketli fixture tool plugin'i tüm yeni bloklarla çiziliyor/etkileşiyor.

**Checkpoint D (T11–T14):** beş gerçek araç Station'da eski davranışlarıyla
Tools içinde çalışıyor; tohumlama/fallback testleri yeşil; eski yerleşik araç
kodu ve Settings satırları kalmamış; `cargo test --locked` ve workspace clippy
yeşil.

### Phase 4 — Sağlamlaştırma, dokümantasyon, kapanış
- **T15:** `tools_probe`, `settings_probe`, `plugin_probe` ve fixture'ların
  güncellenmesi: Tools kabuğu, beş araç akışı, kısayol, tohumlama/fallback,
  paket yaşam döngüsü, boş durum ve selector'lar.
- **T16:** Dokümanlar: README, `docs/plugins.md`, suite
  `settings-schema.md`/`delivery.md`, Installer README; spec durumunun
  güncellenmesi.
- **T17:** Final doğrulama: iki repoda fmt/clippy/test/build, design-token,
  version check; diff ve doküman incelemesi; `tasks/todo.md` kapanışı.

**Checkpoint E (kapanış):** tüm kabul kriterleri işaretli, tüm kapılar yeşil,
spec `uygulama tamamlandı` durumunda.

## Risks and Mitigations

| Risk | Etki | Azaltma |
| --- | --- | --- |
| Yeni ekran bloklarının doğrulaması gevşek kalır, bozuk plugin tüm sayfayı/kaydı etkiler | Yüksek | Kapalı sözlük + `deny_unknown_fields`; ortak id alanı; her blok/effect için core birim testi; geçersiz yanıtta hiçbir kısmi durum uygulanmaz. |
| `invoke` `inputs` haritası eski plugin'lerin sıkı ayrıştırmasını kırar | Yüksek | Harita yalnız ekranda `inputs` varsa gönderilir; Pomodoro gibi eski plugin'ler hiçbir zaman almaz; pomodoro + fixture probe'ları regresyon gate'i. |
| Eski ayar/veri taşıması kullanıcı parolasını/NuGet klasörünü kaybeder veya ikiye çoğaltır | Yüksek | Tohumlama tek seferlik ve atomik; yalnız dosya yokken; başarısızlıkta eski alanlar silinmez; test dosyada parolanın düz metin kalmadığını ve tohumlamanın idempotent olduğunu doğrular. |
| Kısayol tetiği UI thread'i bloklar ya da plugin'in worker çağrısıyla çakışır | Orta | Tetik, mevcut invoke kuyruğundan (`NativeCommand::Invoke`) geçer; kopya worker'da plugin içinde yapılır; eski soket/ping biçimi ve erken çıkış korunur; net thread'de uzun iş yapılmaz. |
| Beş plugin'in aynı anda `store/plugins.rs`/`window.rs` değişikliği çakışır | Orta | Plugin crate'leri ayrı dizinlerde paralel; host tarafı T10→T14 sırayla tek akışta; T15+ sonrası. |
| SnapIt/Keep Awake kodunun Linux'ta derlenmemesi veya suite'i bozması | Orta | `platforms` manifest + Installer skip; crate'lerde Windows kodu cfg arkasında, ortak mantık ve testler iki platformda derlenir; Linux suite/kanal smoke'u üç paket bekler. |
| Windows'a özgü yol/FFI/motor davranışı Linux CI'da görülmez | Orta | Windows kodu ince sarmalayıcı arkasında birim testli; gerçek motor/layout/çağrı davranışı Windows smoke adımı olarak T17'de ayrıca doğrulanır; sözleşme testleri platformdan bağımsız. |
| Tools geçişi sırasında eski sayfaların kaldırılması test/derleme kırılması yaratır | Düşük | T11/T13 aynı akışta sıralı; eski testlerin kapsamı T15'te eşdeğer probe'lara taşınır; her görevden sonra `cargo check --all-targets`. |
| Alan düzenlemesi arka plan tick'i ile ezilir ya da Run eski metni görür | Orta | `inputs` için sayısal `fields` eşitleme kuralları + `inputs` haritası; probe'lar: düzenleme sırasında tick, Run'a güncel metnin gitmesi, blur'da geri dönme. |

## Parallelization Opportunities

- **Bağımsız:** T1, T2, T3 (farklı dosyalar/repolar) eşzamanlı.
- **Bağımsız:** T4–T8 (beş ayrı crate dizini) T2'den sonra eşzamanlı.
- **Sıralı:** T10 → T11 → T12 → T13 → T14 (store/plugins.rs, window.rs ve
  settings.rs çevresinde ortak yüzey).
- **Bağımsız:** T15 (probe'lar) ve T16 (dokümanlar) T14'ten sonra eşzamanlı;
  T16'da Installer dokümanları T9 sonrası başlayabilir.

## Open Questions

- Yok (spec onayıyla Bölüm 1'deki plugin-sahipli platform işi rafinasyonu kabul
  edildi).
