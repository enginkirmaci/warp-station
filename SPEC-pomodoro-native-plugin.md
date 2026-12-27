# Spec Delta: Pomodoro Native Plugin

Durum: uygulama tamamlandı (2026-12-27; onay 2026-12-27)
Tarih: 2026-12-27
Dayandığı spec'ler: [SPEC.md](SPEC.md), [SPEC-installer-packages.md](SPEC-installer-packages.md)

Bu delta, Pomodoro'yu ayrı bir uygulama ve app-backed plugin olmaktan
çıkarıp Station sürecinde çalışan native bir kütüphane plugin'ine taşır. Aynı
zamanda başka Warp uygulamalarının da kullanabileceği native plugin
sözleşmesinin ilk uygulamasıdır; bu işte yalnızca Pomodoro ve Station uygulanır.

## Objective

- `warp-pomodoro` ayrı uygulaması, repoları, app paketi ve CLI/penceresi
  kaldırılır. Kaynak kod Station reposunda `plugins/pomodoro` altında yaşar.
- Pomodoro, Installer ile kurulan ayrı bir `plugin:pomodoro` paketi olarak
  kalır. Paket, platforma özgü native kütüphaneyi (Windows'ta DLL, Linux'ta
  `.so`) ve `plugin.json` manifestini taşır.
- Timer motoru ve tüm Pomodoro durumu bu kütüphanenin içindedir. Station
  kütüphaneyi kendi sürecine yükler; ayrı süreç, `warp-pomodoro` executable'ı,
  kapı protokolü veya durum dosyası üzerinden dışarıdan uygulama yoktur.
- Station ekranı dinamik olarak çizer. Plugin ekranı çalışma zamanında
  deklaratif bir şema olarak verir; Station mevcut `warp-station`/`warpui-kit`
  kontrollerini kullanır, karşılığı olmayanlar için küçük host kontrolleri
  ekler.
- Timer, Station açık olduğu sürece arka planda (bölüm görünmese bile) çalışır;
  Station kapanınca durur. Aynı gün içinde kaldığı yerden devam eder; kayıtlı
  oturum önceki günden kaldıysa sıfırlanır.
- Temiz başlangıç: eski `~/.warp/pomodoro` verisi okunmaz, taşınmaz veya
  silinmez. Pomodoro yeni verisini kendi plugin veri klasöründe tutar.
- Korunan davranış: geri sayım; fazlar (Focus, Short break, Long break); cycle;
  Start/Pause, Skip, Reset; süreler; long-break sıklığı; auto-start; desktop
  bildirim; temel uyarı sesi aç/kapa; Today ve Last 7 days sayaçları.
- Kaldırılan/sadeleşen özellikler: custom ses dosyası ve ses seviyesi; ayrı
  History ekranı; ayrı reduce-motion ayarı; ring animasyonu; mini kart,
  always-on-top, ayrı pencere, "Open Pomodoro".

Başarı: Pomodoro, Windows ve Linux'ta Station içinden ayrı bir uygulama
çalıştırmadan tam kullanılabilir; native plugin paketi Installer ile
kurulup güncellenebilir; ekranı Station'ın tanıdığı deklaratif kontrol
şemasından çizilir; tüm kalite kapıları yeşil kalır.

## Current Behavior

- [SPEC.md](SPEC.md) V1'i tüm pluginleri ayrı OS süreçleri olarak tanımlar:
  plugin kodu Station sürecine yüklenmez, NDJSON protokolü konuşur, gömülü
  sayfası `markdown`/`list`/`status`/`actions` bloklarından çizilir.
- Pomodoro V1'de birinci taraf bir plugin'dir; ancak runtime'ı
  `~/.warp/pomodoro` kapısını kullanan ayrı `warp-pomodoro` uygulamasıdır.
  Station'daki `PomodoroPage` zengin sayfayı kendisi çizer; seçmek uygulamayı
  başlatmaz, Start uygulamayı `--start` ile açar.
- [SPEC-installer-packages.md](SPEC-installer-packages.md) ile Pomodoro
  `plugin:pomodoro` manifest-only, app-backed bir paket olur ve
  `app:warp-pomodoro` paketine bağımlıdır. Station'ın yerleşik Pomodoro adapter'ı
  çalışır; Installer app paketini bağımlılık olarak kurar.
- Pomodoro ayarları, geçmişi ve state'i `~/.warp/pomodoro/` altında
  `settings.json`, `history.json`, `state.json` dosyalarındadır. Uygulamanın
  kendi penceresi, mini kartı, ring'i, custom ses dosyası/seviyesi,
  reduce-motion ayarı, ayrı History sayfası ve "Open Pomodoro" akışı vardır.
- `~/.warp/pomodoro` verisini koruma sözü V1'de verilmiştir. Bu delta onu
  bilinçli olarak kaldırır (aşağıdaki "V1 ve installer delta ile uzlaşma").

## New Behavior

### 1. Terimler ve kapsam

- **Süreç plugin'i:** Mevcut `executable` + NDJSON modeli. V1 davranışı
  değişmez; üçüncü taraf plugin'ler bu modelde kalır.
- **Native plugin:** `library` taşıyan, host sürecine yüklenen plugin.
  Bu delta ile Pomodoro native plugin olur. Host şimdilik Station'dır.
- **Host:** Kütüphaneyi yükleyen, ekranı çizen ve effect'leri uygulayan
  uygulama. Sözleşme başka Warp uygulamaları için tasarlanır; bu işte yalnızca
  Station uygular.
- **Native ekran:** Native plugin'in çalışma zamanında döndürdüğü kapalı
  kontrol şeması. Station tanımadığı blok/alanı çizmez.
- **Paket kimliği:** `plugin:pomodoro`; id `pomodoro` birinci taraf için
  ayrılmıştır.

Native plugin'ler yalnızca Installer'ın suite/kanal paketlerinden kurulur.
Station'ın **Add plugin** akışı `library` taşıyan bir manifesti reddeder; native
kütüphaneler güvenilir paketler olarak herhangi bir yerel klasörden yüklenmez.
Süreç plugin'leri için Add plugin akışı değişmez.

### 2. Kaynak, paket ve manifest

**Station reposu:**

```
plugins/pomodoro/
  Cargo.toml          → kendi lockfile'ı olan bağımsız cdylib crate'i
  Cargo.lock
  plugin.json         → paket manifesti
  src/lib.rs          → ABI export'ları
  src/timer.rs        → eski uygulamadan taşınan timer durum makinesi
  src/settings.rs     → plugin ayarları
  src/history.rs      → tamamlanan çalışma oturumları
  src/state.rs        → kalıcı oturum durumu
  src/ffi.rs          → istek/yanıt zarfı, ABI hataları
  src/screen.rs       → native ekran blokları
```

`plugins/pomodoro` gpui'ye, `warp-station` binary'sine veya `warpui-kit` UI
kitlerine bağımlı değildir; yalnızca timer/veri/JSON/ABI mantığını taşır.
Kendi `Cargo.toml` ve `Cargo.lock` dosyasıyla, repodaki sabitlenmiş toolchain
kullanılarak derlenir.

`plugins/pomodoro/plugin.json` örneği (paket sürümü, kurulu 1.0.0 app-backed
paketin güncellemeyle değişmesi için artırılır; örnekte 2.0.0):

```json
{
  "schema_version": 1,
  "id": "pomodoro",
  "name": "Pomodoro",
  "description": "Focus timer",
  "version": "2.0.0",
  "library": {
    "linux": "lib/libpomodoro.so",
    "windows": "lib/pomodoro.dll"
  },
  "abi_version": 1
}
```

Manifest kuralları:

- Manifest şeması `schema_version: 1` kalır. Yeni `library` ve `abi_version`
  alanları geriye uyumlu ek alanlardır; bilinmeyen üst düzey alanlar yine yok
  sayılır.
- Bir plugin'in runtime kaynağı tam olarak bir tanedir:
  1. `executable`: mevcut süreç plugin'i;
  2. `library` + `abi_version`: native plugin;
  3. ne executable ne library, ama boş olmayan `requires`: mevcut app-backed
     paket biçimi (başka bir yerleşik adapter'ı yoksa Station'da bloke kalır).
- `executable` ile `library` birlikte bulunamaz. `abi_version` yalnızca
  `library` ile anlamlıdır; library varken zorunludur ve bu sürümde yalnızca
  `1` kabul edilir. Desteklenmeyen değer açık hatayla reddedilir.
- `library`, `executable` gibi `linux` / `windows` anahtarlı bir nesnedir.
  Geçerli platformun anahtarı zorunludur; değer paket köküne göre göreli,
  paket dışına çıkmayan bir dosya yoludur. Kurulu pakette dosya regular file
  olmalıdır; Unix'te çalıştırma biti aranmaz. Sembolik bağlantı çözümü paket
  dışına çıkamaz.
- `requires` native plugin'de de kullanılabilir; boş olabilir. `library`
  varken `requires` boşsa paket kendi kendine yeterlidir.
- `window: true` yalnızca süreç plugin'leri içindir; `library` taşıyan bir
  manifestte `window: true` reddedilir. Native plugin kendi penceresini açamaz.
- `pomodoro` id'si birinci taraf için ayrılmıştır. Fonksiyonlar, konum ve
  timer ikonu korunur; paket Station'ın plugin paketi klasörüne kurulur.
- Paket yükü (`payload`) için native plugin'de yalnızca `plugin.json` ve
  geçerli platformun `library` yolu altındaki derlenmiş kütüphane bulunur.
  Kaynak dosyaları, `Cargo.toml`, `Cargo.lock` ve `target/` pakete girmez.
  Kütüphane çalışma zamanında Station'ın özel önbelleğine kopyalanıp oradan
  yüklenir (bkz. Bölüm 5); bu, Windows'ta paket güncelleme/kaldırmayı paket
  dosyası kilitliyken engellemez.
- Kurulum yolu `~/.warp/station/plugins/pomodoro/`; plugin verisi
  `~/.warp/station/plugin-data/pomodoro/` altındadır. Eski
  `~/.warp/pomodoro/` yolu bu plugin tarafından okunmaz.

### 3. Native ABI v1

ABI, C ABI'dir; Rust dışındaki diller de aynı imzayı uygulayabilir. Host
kütüphaneyi `libloading` benzeri platform yükleyicisiyle yükler, ABI sürümünü
kontrol eder ve tek bir örnek (`instance`) olarak kullanır. Bir plugin id'si
için en fazla bir yüklü kütüphane örneği vardır; çoklu örnek bu delta dışıdır.

**Export edilen semboller:**

```c
typedef struct WarpPluginBuffer {
    uint8_t *ptr;
    size_t len;
} WarpPluginBuffer;

uint32_t warp_plugin_abi_version(void);
WarpPluginBuffer warp_plugin_call(const uint8_t *request, size_t request_len);
void warp_plugin_free(WarpPluginBuffer response);
```

- `warp_plugin_abi_version` `1` döndürmelidir. Sembol yoksa veya farklıysa
  plugin aktive edilmez; Station açık bir sürüm uyumsuzluğu hatası gösterir.
- `warp_plugin_call` request buffer'ını UTF-8 JSON olarak okur; yanıtı kendi
  ayırıcısından ayırır ve `WarpPluginBuffer` olarak döndürür. Host yanıtı
  okuduktan sonra aynı kütüphanenin `warp_plugin_free` sembolüyle serbest
  bırakır. Host yanıt 8 MiB'ı aştığında onu reddeder (mevcut
  süreç protokolü sınırıyla aynıdır).
- Plugin kütüphaneyi terk eden bir panic üretmemelidir. Export'lar
  `catch_unwind` ile hata zarfına çevrilir; Rust ABI'si değil, yalnızca bu C
  ABI'si sözleşmedir.
- Tek örnek kuralı: `init` çağrısı bir kez yapılır; sonra `ui`, `invoke`,
  `tick` çağrıları gelir; `shutdown` en son çağrıdır. Host kütüphaneyi
  boşaltmadan önce `shutdown`'ı çağırır. Çağrılar tek bir Station worker
  thread'inde sırayla yapılır; plugin aynı anda birden fazla çağrıyı
  görebileceğini varsaymaz.

**İstek zarfı:**

```json
{"method": "init",   "params": {"plugin_id": "pomodoro", "package_dir": "...", "data_dir": "..."}}
{"method": "ui",     "params": {}}
{"method": "invoke", "params": {"action": "primary", "value": null, "now_ms": 1790000000000}}
{"method": "tick",   "params": {"now_ms": 1790000000000}}
{"method": "shutdown", "params": {}}
```

- `init`: plugin durumunu ve ayarlarını `data_dir` altından yükler. `data_dir`
  host tarafından oluşturulmuş olur. `package_dir` ileride varlık kullanımı
  için verilir; bu sürümde Pomodoro kullanmaz.
- `ui`: yan etkisiz güncel ekranı döndürür.
- `invoke`: `action` bir buton, alan veya switch id'sidir. Butonlarda `value`
  yoktur/`null`'dır; alanlarda sayı, switch'lerde boolean gelir. `now_ms`
  host'un o anki Unix epoch milisaniyesidir; timer çalışıyorsa eylem öncesi
  geçen süre hesaba katılır.
- `tick`: host tarafından aktifken yaklaşık saniyede bir çağrılır. Plugin,
  `now_ms` ile geçen süreyi timer'a uygular; faz bitişlerini ve auto-start'ı
  işler. Görünürlükten bağımsız çalışır.
- `shutdown`: kalıcı state'i yazar ve kaynakları bırakır; sonraki `call`
  yapılmaz.

**Yanıt zarfı:**

```json
{"ok": true, "result": {"blocks": []}, "effects": []}
{"ok": false, "error": "human-readable message"}
```

- `ui`, `invoke` ve `tick` yanıtlarında `result` güncel ekran nesnesidir
  (`{"blocks": [...]}`). `effects` opsiyoneldir; yoksa boş sayılır.
- `init` ve `shutdown` yanıtlarında `result` `null` olabilir; host ekran
  bloklarını aramaz.
- `ok: false` veya geçersiz JSON/UTF-8 host için plugin hatasıdır; yanıtın
  hiçbir parçası uygulanmaz.
- Host yanıtı tamamen doğruladıktan sonra effect'leri sırayla uygular.
  Bilinmeyen effect türü, bilinmeyen alan veya geçersiz değer tüm yanıtı
  geçersiz kılar; yarım ekran veya yarım effect uygulanmaz.

**Etkiler (effects):**

| Tür | Alanlar | Station davranışı |
| --- | --- | --- |
| `notify` | `summary` (zorunlu string), `body` (zorunlu string), `severity` (`success`/`info`/`error`, varsayılan `info`) | `warpui-kit-platform::desktop_notify::publish` ile masaüstü bildirimi yayınlar. Station'ın genel bildirim filtreleri/odak kapısı bu effect'i engellemez; plugin'in kendi `desktop_notifications` ayarı kapıdır. |
| `alert` | — | `warpui-kit-platform::alert` ile paketli Pomodoro chime'ını sabit varsayılan seviyede çalar. Kullanıcının `sound_enabled` ayarı plugin tarafından kapıdır. |

Plugin, effect'leri yalnızca doğal faz bitişlerinde bir kez üretir; aynı
geçişin tekrar bildirilmesinden plugin sorumludur. Bildirim metinleri eski
uygulamanın faz-bitiş başlık/gövdeleriyle aynı kalır (Work için "Work session
complete" / "A short break is next." veya "A long break is next."; break'ler
için "Break over" / "Back to work."; uygulama adı "Warp Pomodoro" olarak
korunur). Ses, custom dosya veya volume ayarı kullanmaz.

### 4. Deklaratif ekran şeması ve kontrol kataloğu

Native plugin ekranı `{"blocks": [...]}` biçimindedir. Station bu şemayı
kapalı bir sözlük olarak doğrular ve kendi kontrolleriyle çizer. Mevcut süreç
protokolünün dört bloğu (`markdown`, `list`, `status`, `actions`) aynı JSON
biçimleriyle native şemada da geçerlidir; aşağıdaki bloklar eklenir. Süreç
plugin'lerinin protokolü bu dört blokla sınırlı kalır.

| Blok | Alanlar | Station'da kullanılan kontrol |
| --- | --- | --- |
| `markdown` | `text` | Mevcut Markdown renderer'ı (değişmez). |
| `list` | `items`: `title`, opsiyonel `subtitle`/`badge`/`tone`/`action` | Mevcut plugin list-row renderer'ı (değişmez). |
| `status` | `label`, opsiyonel `tone` | Mevcut plugin durum etiketi. |
| `actions` | `items`: `id`, `label`, opsiyonel `kind` (`primary`/`secondary`), `disabled` | Mevcut primary/neutral düğmeler; eylem `invoke` gönderir. |
| `display` | `value` (zorunlu string), opsiyonel `label` (string) | Büyük, monospace okuma; etiketi küçük başlık. Eski `PomodoroPage`'in geri sayım tipografisi bu host kontrolüne terfi eder. |
| `metrics` | `items`: `{label, value}` (ikisi de string) | Mevcut Pomodoro kartındaki etiket/değer istatistik düzeni; host'ta yeni ama tekrar kullanılabilir `metric` kontrolü. |
| `fields` | `items`: `{id, label, value: number, min, max, suffix?: string}` | Station ayarlarındaki `InputState` metin alanı + etiket satırı deseni; sayısal değer commit'te `invoke` ile gönderilir. |
| `switches` | `items`: `{id, label, value: boolean}` | `warpui-kit-core::settings::switch_row` / kit `Switch`; değişimde `invoke` ile yeni değer gönderilir. |
| `section` | `title` (zorunlu string), opsiyonel `description`, `blocks` (iç içe section yok) | Mevcut `shell`/kart ve bölüm başlığı düzeniyle gruplama. |

- `display` dışındaki yeni blokların hepsi mevcut host parçalarından türetilir;
  yeni görsel token, renk veya serbest çizim icat edilmez. `display`, `metrics`,
  `fields`, `switches` ve `section` dışında yeni bir blok eklenmez.
- `actions` id'leri, `fields` id'leri ve `switches` id'leri tek bir eylem
  ad alanını paylaşır; tekrar eden veya boş id bütün görünümü geçersiz kılar.
  `fields` için `min <= max`, değerler sayı; `switches` değerleri boolean;
  `tone` yalnızca mevcut ton kümesidir. Bilinmeyen blok türü/alanı, eksik
  zorunlu alan veya geçersiz tür tüm görünümü reddeder.
- `fields` ve `switches`, `invoke` yanıtıyla plugin'ten gelen yeni değerle
  güncellenir. Yazma sırasında gelen periyodik `tick` görünümü, kullanıcının
  o an düzenlediği alanı ezmez; alan commit edilmeden plugin değeriyle
  yeniden yazılmaz. Arka arkaya isteklerde bütün etkileşimli kontroller
  pasifleştirilir; UI thread'i beklemez.
- `section` yalnızca bir düzey yuvalanabilir; başka section veya bilinmeyen
  blok reddedilir. Sayfa zaten kaydırılabilir; ekran büyüklüğü/satır sayısı
  için üst sınır host'ta uygulanır.

Pomodoro ekranı bu şemayla şöyle ifade edilir (örnek; değerler dinamik):

```json
{
  "blocks": [
    {
      "type": "section",
      "title": "Timer",
      "blocks": [
        {"type": "status", "label": "Running", "tone": "success"},
        {"type": "display", "label": "Focus", "value": "25:00"},
        {"type": "metrics", "items": [
          {"label": "Cycle", "value": "1 of 4"},
          {"label": "Today", "value": "2"},
          {"label": "Last 7 days", "value": "9"}
        ]},
        {"type": "actions", "items": [
          {"id": "primary", "label": "Pause", "kind": "primary"},
          {"id": "skip", "label": "Skip"},
          {"id": "reset", "label": "Reset"}
        ]}
      ]
    },
    {
      "type": "section",
      "title": "Settings",
      "blocks": [
        {"type": "fields", "items": [
          {"id": "work_minutes", "label": "Focus", "value": 25, "min": 1, "max": 1440, "suffix": "min"},
          {"id": "short_break_minutes", "label": "Short break", "value": 5, "min": 1, "max": 1440, "suffix": "min"},
          {"id": "long_break_minutes", "label": "Long break", "value": 15, "min": 1, "max": 1440, "suffix": "min"},
          {"id": "long_break_every", "label": "Long break every", "value": 4, "min": 1, "max": 12}
        ]},
        {"type": "switches", "items": [
          {"id": "auto_start_breaks", "label": "Auto-start breaks", "value": true},
          {"id": "auto_start_work", "label": "Auto-start focus", "value": false},
          {"id": "desktop_notifications", "label": "Desktop notifications", "value": true},
          {"id": "sound_enabled", "label": "Alert sound", "value": true}
        ]}
      ]
    }
  ]
}
```

### 5. Station native runtime yaşam döngüsü

- **Etkinleştirme:** Kurulu ve etkin bir native plugin, paket kaydı
  hazır olduğunda yüklenir; Station açılışında ve paket/aktivasyon
  değişiminde uzlaştırılır. Sayfa seçimi örneği başlatmaz; plugin zaten
  etkindir. Tek instance kuralı korunur.
- **Worker:** Her native plugin için bir Station worker thread'i vardır. Yükleme,
  `init`, `ui`, `invoke`, `tick` ve `shutdown` çağrıları bu thread'de
  serileştirilir; UI thread'i FFI çağrısı yapmaz. Worker sonucu/effect'i UI
  tarafına aktarır.
- **Periyodik tick:** Aktif native plugin'ler için host yaklaşık saniyede bir
  `tick` çağırır. Bu, Pomodoro sayfası görünmese, pencere odaklı olmasa veya
  minimize olsa da sürer; Station kapanınca durur. `now_ms` host saatinden
  gelir. Geciken bir tick, geçen süreyi `now_ms` farkından hesaplar; birden
  fazla faz sınırı atlanırsa plugin her geçişi sırayla işler.
- **Sayfa:** Pomodoro sayfası (ve ileride başka native plugin sayfaları) genel
  native ekran renderer'ıyla çizilir. Sayfa açıldığında host `ui` çağırır;
  görünürken tick sonuçları görünümü günceller. Sayfa gizliyken tick sürer,
  dönen görünüm doğrulanır ve önbelleğe alınır; effect'ler yine uygulanır.
- **Eylemler:** Buton/alan/switch etkileşimi `invoke` üretir; yanıt doğrulanır,
  görünüm ve effect'ler uygulanır. İstek sürerken etkileşimli kontroller
  pasif olur; ikinci eylem sıraya alınmaz.
- **Paket önbelleği ve sıcak değişim:** Host, kütüphaneyi yüklemeden önce
  kurulu paketteki dosyayı `~/.warp/station/plugin-cache/<id>/` altındaki
  özel bir kopyaya çıkarır ve kopyayı yükler. Paket dosyası böylece Windows'ta
  yüklüyken kilitlenmez. Installer paketi günceller/kaldırırsa Station bir
  sonraki paket kontrolünde eski oturumu `shutdown` ettikten sonra boşaltır;
  yeni paket varsa yeni kopyayla yeniden yükler. Kopya dizinleri boşaltmada
  temizlenir; çökme sonrası kalanlar açılışta süpürülür. Plugin verisi
  silinmez. Installer, native plugin dosyaları için Station'ı kapatmaya
  zorlamaz.
- **Hatalar:** Manifest, kütüphane dosyası, ABI sürümü veya `init` hatası
  aktivasyonu açık bir nedenle bloke eder; rail'de görünmez, Plugins satırı
  nedenini gösterir. Çalışma zamanındaki `ui`/`invoke`/`tick` hatası,
  bozuk JSON/şema/effect veya beklenmeyen cevap tick döngüsünü durdurur ve
  sayfada açık hata + Retry gösterir; Station UI'ı çalışmaya devam eder.
  Retry native oturumu (paket aynıysa yeniden yükleyerek) başlatmayı dener.
  Hata halinde kısmi ekran/effect uygulanmaz.
- **Kapatma:** Station normal çıkışında tüm native oturumları `shutdown` eder,
  worker'ları birleştirir ve kütüphaneleri boşaltır. Paket devre dışı
  bırakma/kaldırma da aynı kapatma yolunu kullanır; aynı gün içinde yeniden
  etkinleştirme state'ten devam eder.
- **Eski Pomodoro adapter'ı:** Station'ın yerleşik Pomodoro adapter'ı, sabit
  `PomodoroPage` yönlendirmesi ve `warp-pomodoro` kapı istemcisi kaldırılır.
  Süreç plugin'i mekanizması (`executable` + NDJSON) etkilenmez.
- **Add plugin:** Native (`library`) manifestleri yerel Add plugin akışında
  reddedilir; bu kısıt `validate_local_install` düzeyinde açık mesajla
  uygulanır. Süreç plugin'leri eklenmeye devam eder.

### 6. Pomodoro davranışı, ayarlar ve veri

- **Timer/state:** Eski `warp-pomodoro` uygulamasının timer durum makinesi,
  ayarları, geçmişi ve durum modeli Station reposuna taşınır; ayrı süreç,
  kapı veya pencere kodu taşınmaz. Davranış korunur:
  - Üç faz (Focus, Short break, Long break); süreler, long-break sıklığı,
    auto-start breaks/focus.
  - Start/Pause; Reset fazı tam süreye döndürüp duraklatır (cycle'ı sıfırlamaz);
    Skip fazı erken bitirir, çalışma oturumunu geçmişe yazmaz ve çalışma
    durumunu korur; doğal tamamlanan Focus oturumu geçmişe yazılır ve cycle'ı
    ilerletir; Long break döngüyü sıfırlar.
  - Ayarlar değişince mevcut faz tam süredeyse yeni süreyi alır; yarıdaysa
    kalan süre yeni süreyle sınırlanır; cycle sayısı yeni sıklığa sınırlanır.
  - Faz bitişinde auto-start ayarına göre sonraki faz başlar veya duraklamış
    olarak kalır.
- **Varsayılanlar ve sınırlar:** Focus 25 dk, Short break 5 dk, Long break 15
  dk, Long break every 4, auto-start breaks açık, auto-start focus kapalı,
  desktop notifications açık, alert sound açık. Süreler 1..=1440 dk, long-break
  every 1..=12. Bu değerler kullanıcı tarafından Pomodoro sayfasındaki
  alan/switch'lerden değiştirilebilir; Station'ın `AppSettings` içine
  yazılmaz.
- **Kalıcılık ve gün dönümü:**
  - Veri klasörü `~/.warp/station/plugin-data/pomodoro/`; dosyalar plugin'e
    aittir (`settings.json`, `history.json`, `state.json`). Station bu klasörü
    oluşturur ve `init`'e `data_dir` olarak verir; dosya biçimi plugin'in
    sözleşmesidir. Eski `~/.warp/pomodoro/*` okunmaz, taşınmaz, silinmez.
  - Temiz başlangıçta geçerli varsayılanlarla yeni bir Focus fazı tam sürede
    ve duraklamış olarak başlar; Today / Last 7 days sıfırdır.
  - `state.json` faz, kalan süre, cycle sayısı, çalışıyor/durabilir durumu ve
    oturumun yerel tarihini taşır. Kenarlarda (start/pause/reset/skip/faz
    bitişi/ayar değişimi) ve temiz `shutdown`'da yazılır; her tick'te değil.
  - Station kapatıldığı için geçen süre timer'a sayılmaz. Aynı yerel güne ait
    kayıt geri yüklendiğinde kalan süre/faz/cycle ve çalışma durumu korunur;
    kayıt "çalışıyor" ise ilk tick'lerle kaldığı yerden devam eder, "duraklamış"
    ise duraklamış kalır.
  - Kayıt önceki bir yerel günden kaldıysa yeni güne geçilmiş sayılır ve
    oturum sıfırlanır: Focus fazı tam sürede, cycle 0, duraklamış. Geçmiş
    (Last 7 days) korunur; Today sayacı yeni gün için sıfırdan hesaplanır.
  - Station açıkken gece yarısını kesintisiz geçen çalışan bir oturum
    sıfırlanmaz; yalnızca günlük sayaçlar yeni yerel güne göre hesaplanır.
    Yeni-gün sıfırlaması kayıtlı oturumun geri yüklenmesine uygulanır.
  - `history.json` tamamlanan Focus oturumlarını tutar; Today ve Last 7 days
    bu kayıtlardan yerel takvime göre hesaplanır. Kayıtlar en fazla son 500
    tamamlanan Focus oturumuyla sınırlanır; ayrı History ekranı yoktur.
- **Bildirim ve ses:** Plugin, faz bitişlerinde `notify` ve `alert`
  effect'lerini kendi `desktop_notifications` / `sound_enabled` ayarlarına
  göre üretir. Station bu effect'leri pencere odaklı/odaksız ayrımı yapmadan
  uygular. Custom ses dosyası, ses seviyesi ve reduce-motion ayarı yoktur;
  paketli uyarı sesi sabit varsayılan seviyede çalar.
- **Ekran:** Pomodoro sayfası Bölüm 4'teki iki section'ı gösterir: "Timer"
  (durum, faz/kalan süre, Cycle/Today/Last 7 days, Start/Pause–Skip–Reset) ve
  "Settings" (dört sayısal alan, dört switch). Start/Pause etiketi phase ve
  running durumuna göre plugin tarafından belirlenir; Skip yalnızca çalışırken
  etkinleştirilir. "Not running" / "last seen" durumu yoktur; plugin her zaman
  yüklü oturumdur. "Open Pomodoro", pencere, mini kart, always-on-top ve ring
  yoktur.
- **Rail ve yönlendirme:** Pomodoro birinci taraf plugin olarak eski rail
  konumunda (Summary'den sonra, Tools'tan önce) ve timer ikonuyla görünür;
  rail seçicisi `rail-pomodoro` korunur. Etkin değilse rail girişi yoktur;
  `WARP_STATION_PAGE=pomodoro` etkinse Pomodoro sayfasını, değilse Repos'u açar.
  Sayfa başlığı manifest adı/açıklamasıdır. Rail/sayfa eski `PomodoroPage`'e
  özel değildir; genel native ekran renderer'ı kullanılır. Eski zengin sayfa
  seçicileri (`pomodoro-page` ve sayfa içi eski kontroller) kaldırılır; yeni
  generic native ekran seçicileri/probe'ları bunların yerini alır.
- **Eski uygulama:** `warp-pomodoro` penceresi, mini kartı, CLI'sı, kapı
  protokolü, tek örnek kilidi ve ayrı kullanıcı verisi bu plugin'in parçası
  değildir. Eski uygulamanın kaynak ağacı Station'a taşınır; kendi reposu
  emekliye ayrılır.

### 7. Installer, build/paketleme ve repo taşıma

- **Suite yapılandırması:**
  - `[apps.warp-pomodoro]` pin'i kaldırılır; suite artık `warp-pomodoro`
    uygulaması üretmez ve `app:warp-pomodoro` paketi yoktur.
  - `[plugins.pomodoro]` yeni bir app kaynaklı plugin girdisi kullanır:

    ```toml
    [plugins.pomodoro]
    app = "warp-station"
    path = "plugins/pomodoro"
    requires = []
    ```

  - Plugin pin'ine yeni kaynak türü eklenir: `app`, mevcut bir
    `[apps.<name>]` pinini adlandırır; `path`, o app checkout'u (`apps/<name>`)
    altındaki paket klasörüdür ve dışına çıkamaz. `app`, `repo` ile birlikte
    kullanılamaz; `path` zorunludur. `warp-installer setup` app checkout'larını
    zaten yönettiği için ayrı Pomodoro checkout'u yoktur. App checkout'u hazır
    değilse build, `warp-installer setup` çalıştırmayı söyleyen açık bir
    hatayla durur.
  - Native plugin paketleri için `requires` kuralı değişmez; boş liste
    geçerlidir. `suite.toml` açıklaması/dokümanı güncellenir.
- **Native build:** Installer, `library` taşıyan bir plugin kaynağını
  derler. Kaynak klasör bir Cargo paketidir ve tam olarak bir `cdylib` hedefi
  tanımlar; Installer bu paketi host platform için release kipinde, suite'in
  ortak target dizini ve sabitlenmiş toolchain'iyle, lockfile'a saygılı
  şekilde derler. Derlenen kütüphanenin dosya adı, manifestteki geçerli
  platform `library` yolunun dosya adıyla eşleşmelidir. Installer bunu payload
  içindeki o yola yerleştirir; payload'a yalnızca `plugin.json` ve bu
  kütüphane girer. Kaynak manifestinde kütüphane dosyasının önceden var olması
  beklenmez; varlık, build sonrası payload'da ve kurulu pakette aranır.
  Kütüphane dosyası regular file olmalıdır; Unix'te çalıştırma biti gerekmez.
- **Fingerprint/build/publish:** Native plugin paketinin fingerprint'i
  kütüphaneyi üreten kaynak dosyaları, `Cargo.toml`/`Cargo.lock`, manifest ve
  toolchain/build kurallarını kapsar; değişen-only build, clean/allow-dirty
  ve artefakt üretimi mevcut plugin kurallarıyla aynıdır. Archive adı/yolu,
  digest, boyut, retention, kanal `plugins` bölümü, suite paket indeksi ve
  `packages on/off` akışları değişmez. Artefakt `lib/...` dosyasını içerir;
  eski istemciler yalnızca manifest alanlarını bilmedikleri için mevcut
  davranışlarını korur.
- **Manifest kuralları:** Installer'ın plugin manifest ayrıştırıcısı da
  `library`/`abi_version` alanlarını aynı kurallarla kabul eder ve yalnızca
  geçerli platform dosyasını kurulu pakette doğrular. `executable`/`library`
  birbirini dışlar; `abi_version` library varken 1 olmalıdır; library varken
  `window: true` reddedilir. Paket kaydı şeması değişmez:
  `PluginPackage` için `executable` `null`, `files` manifest ve kütüphaneyi
  içerir; `install_dir` yine plugin klasörüdür.
- **Kurulum/güncelleme:** `warp-installer packages on plugin:pomodoro` eksik
  bağımlılık kurmaz (bağımlılık yoktur); app paketi kurulmaz. Eski app-backed
  `plugin:pomodoro` 1.0.0 kuruluysa yeni sürüm güncellemede değişir. Station
  paketi kurulu olmadığı sürece plugin aktif olmaz. Installer, native
  kütüphaneleri Station'dan önce kapatmaz; host kütüphaneyi özel kopyadan
  yüklediği için paket dosyaları güncelleme/kaldırmada kilitlenmez (Windows
  dahil). Plugin verisi Installer kaldırmasında korunur.
- **Retirement sınırı:** Bu delta'nın uygulaması eski `warp-pomodoro` kaynağını
  Station'a taşır, app pin'ini ve app paketi üretimini kaldırır. Uygulama
  paketlerinin uzak repo silinmesi ve daha önce yayınlanmış kanal
  manifestlerindeki `app:warp-pomodoro` girdilerinin temizlenmesi ayrı bir
  yayın/repo operasyonudur. Kurulu makinelerde eski `app:warp-pomodoro`
  paketinin otomatik kaldırılması bu kapsamda değildir; `packages off` ile
  ayrıca kaldırılabilir. `~/.warp/pomodoro` verisi de silinmez.
- **Station repo taşıması:** `warp-pomodoro` deposundaki timer/geçmiş/ayar
  kaynağı `plugins/pomodoro` altına taşınır; eski uygulama pencere/UI/kapı
  kodu taşınmaz. Station'ın eski `src/ui/pomodoro.rs` ve
  `crates/warp-station-core/src/pomodoro.rs` kapı istemcisi kaldırılır. Eski
  repo, kaynak taşındıktan sonra emekliye ayrılır; Station ve suite
  dokümanlarında eski app yolu/kurulumu kalmaz.

### 8. V1 ve installer delta ile uzlaşma

- **Plugin kodu Station sürecine yüklenmez** kuralı süreç plugin'leri için
  geçerlidir; native pluginler bilinçli istisnadır, güvenilir birinci taraf
  paketlerden gelir ve bu delta dışında yerel/üçüncü taraf native yükleme yoktur.
- V1'in "Pomodoro bugünkü zengin sayfasını, pasif davranışını ve verisini
  korur" ve "`warp-pomodoro` uygulamasında/verisinde değişiklik yapılmaz"
  maddeleri bu delta ile değiştirilir: uygulama kaldırılır; sayfa native
  deklaratif ekranla çizilir; veri temiz başlar. "Open Pomodoro", pasif
  seçim, uygulama başlatma ve kapı yolu yoktur.
- V1'in "Pomodoro etkinleştirme için eski `pomodoro.enable_pomodoro` tercihi
  korunur" davranışı korunur; `plugins.enabled` açık değer yazıldığında
  önceliklidir. Pomodoro'nun ilk kurulumda varsayılan etkinliği birinci taraf
  istisnası olarak kalır.
- Installer delta'sının app-backed `plugin:pomodoro → app:warp-pomodoro`
  bağımlılığı, manifest-only paket kuralı ve yerleşik Pomodoro adapter'ı bu
  delta ile kaldırılır. Native paket, `library` + `abi_version` ile gelir;
  bağımlılık listesi boştur. `requires` alanı başka paketler için anlamını
  korur.
- Installer delta'sının Station'da yerel plugin ekleme akışı korunur; ancak
  native manifestler bu akışta reddedilir. Paket kaydı, kanal manifesti ve
  suite paket indeksi şemaları değişmez.
- V1'in süreç plugin'i protokolü ve dört bloklu `PluginView`'i değişmez;
  native ekran şeması ayrı bir sözlüktür ve aynı dört blok + yeni host
  kontrollerini kullanır.
- Eski Pomodoro testleri/probe'ları kaldırılan yüzeylere göre güncellenir;
  yeni native davranış için en az eşdeğer kapsam eklenir.

## Tech Stack

- Rust 2024, sabitlenmiş Rust 1.100 toolchain, `rustfmt`, clippy
  `-D warnings`; yeni `#[allow]`/stub/atlama yok.
- Station app + `crates/warp-station-core` (gpui'siz) + yeni
  `plugins/pomodoro` cdylib crate'i. Plugin crate'i yalnızca timer/veri/JSON/FFI
  için gerekli bağımlılıkları taşır (`serde`, `serde_json`, `chrono`); gpui,
  `warpui-kit-*`, ağ veya dosya izleyici bağımlılığı yoktur.
- Station host'u kütüphane yüklemek için doğrudan `libloading` 0.8.x
  kullanır (Cargo.lock'ta zaten bulunur; doğrudan bağımlılık eklenir). Yeni
  bir platform/runtime crate'i veya sandbox runtime'ı eklenmez.
- Installer native kütüphaneyi Cargo ile derler; mevcut paket kaydı
  (`warpui-kit-platform::packages`), kanal manifesti ve suite paket indeksi
  şemaları değişmez. Yeni harici servis yoktur.
- Platformlar: Linux ve Windows. Kütüphane adları manifestte platforma göre
  verilir (`lib/libpomodoro.so`, `lib/pomodoro.dll`); ABI C olduğu için aynı
  protokol iki platformda da geçerlidir.

## Commands

Kök dizinden, sabitlenmiş toolchain ile:

```sh
# Warp Station (bu repo kökünden)
cargo build --locked
cargo test --locked
cargo test --manifest-path crates/warp-station-core/Cargo.toml
cargo test --locked --manifest-path plugins/pomodoro/Cargo.toml
cargo test --locked --test plugin_probe
cargo test --locked --test pomodoro_probe --test settings_probe
cargo fmt --all --check
cargo fmt --manifest-path plugins/pomodoro/Cargo.toml --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --manifest-path plugins/pomodoro/Cargo.toml --all-targets -- -D warnings
python3 scripts/version.py check

# Warp Suite (../warp-suite kökünden)
cargo test -p warp-installer
cargo test -p warpui-kit-platform
cargo clippy -p warp-installer --all-targets -- -D warnings
cargo clippy -p warpui-kit-platform --all-targets -- -D warnings
cargo fmt --all --check
cargo build -p warp-installer
python3 scripts/meta/version.py check
warp-installer build --plugin pomodoro
warp-installer channel publish local-dev --local --plugin pomodoro
```

Not: `warp-station-core` ayrı paket/lockfile taşır; `plugins/pomodoro` da
kendi Cargo paketi/lockfile'ı ile ayrı test edilir. Installer'daki native
plugin build/publish yolları, mevcut suite komutlarının kullanıcı sözleşmesini
değiştirmez; yalnızca plugin build adımı kütüphaneyi derler.

## Project Structure

**Warp Station (`warp-station`):**

```
plugins/pomodoro/
  Cargo.toml, Cargo.lock, plugin.json
  src/lib.rs           → ABI export'ları, init/shutdown yaşam döngüsü
  src/timer.rs         → faz/cycle/remaining/auto-start durum makinesi
  src/settings.rs      → plugin ayarları, varsayılanlar, sınırlar
  src/history.rs       → tamamlanan Focus oturumları, Today/Last 7 days
  src/state.rs         → aynı gün devam / yeni gün sıfırlama kalıcılığı
  src/screen.rs        → native ekran blokları ve ekran örnekleri
  src/ffi.rs           → C ABI tamponu, JSON istek/yanıt, panic sınırı
crates/warp-station-core/src/plugin/
  manifest.rs          → library/abi_version, runtime türü, yerel ekleme reddi
  packages.rs          → native library yolu, activation/launch görünümü
  native/              → yeni: yükleyici, worker, ABI/yanıt/effect doğrulama,
                         ekran şeması, private cache kopyası
  process.rs           → mevcut süreç oturumu (değişmez)
  ui.rs                → süreç plugin'i PluginView (değişmez)
src/store/plugins.rs   → native oturum yaşam döngüsü, arka plan tick'i, önbellek
src/ui/plugins.rs      → native ekran renderer'ı, yeni host kontrolleri
src/ui/window.rs       → Pomodoro'yu genel plugin sayfası/rail'i ile yönlendirme
src/ui/pomodoro.rs     → kaldırılır (özel zengin sayfa)
crates/warp-station-core/src/pomodoro.rs → kaldırılır (eski kapı istemcisi)
tests/plugin_probe.rs  → native fixture + genel sayfa/kontrol/yaşam döngüsü
tests/pomodoro_probe.rs→ native Pomodoro davranışı; eski özel sayfa testleri
                          yerine güncellenmiş senaryolar
tests/settings_probe.rs→ Plugins satırı, kaldırılan Pomodoro app satırı
tests/fixtures/native_plugin/ → test-özel küçük cdylib fixture (kaynak)
docs/plugins.md        → native plugin ABI/ekran/kurulum rehberi
README.md, docs/...    → Pomodoro'nun yeni yolu, eski app/veri yolu kaldırma
```

**Warp Suite (`warp-suite`):**

```
suite.toml                                   → app pin kaldırılır; plugin app kaynağı
tools/warp-installer/src/engine/config.rs    → plugin pin'ine app kaynağı
tools/warp-installer/src/engine/plugins.rs   → library/abi_version manifesti,
                                               app checkout'tan plugin kaynağı
tools/warp-installer/src/engine/build.rs     → native cdylib build + payload
                                               (yalnızca manifest + kütüphane)
tools/warp-installer/tests/                  → native manifest/build/publish/
                                               install/update testleri
kits/warpui-kit-platform/                    → paket kaydı şeması aynı; gerekirse
                                               yalnızca doğrulama/test güncellemesi
docs/agents/delivery.md, settings-schema.md, README.md → güncelleme
```

- `~/.warp/station/plugin-data/pomodoro/` plugin verisi; yeni
  `~/.warp/station/plugin-cache/pomodoro/` geçici yükleme kopyaları. Eski
  `~/.warp/pomodoro` dokümanlardan kaldırılır (dosyalar kullanıcıda kalır).
  Yeni plugin veri ve cache yolları `docs/agents/settings-schema.md` içinde
  belgelenir.
- Test fixture'ı gerçek ürün plugin'i değildir; genel ABI/ekran/effect
  sözleşmesini sınayan test-özel küçük bir cdylib'dir. Pomodoro crate'inin
  kendi testleri gerçek timer/veri mantığını sınar. Testler gerçek
  `~/.warp`'a, ağa veya gerçek kullanıcı verisine dokunmaz.

## Code Style

Örnek (plugin crate'inin dışa açılan C ABI sınırı):

```rust
#[repr(C)]
pub struct WarpPluginBuffer {
    pub ptr: *mut u8,
    pub len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn warp_plugin_abi_version() -> u32 {
    ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn warp_plugin_call(request: *const u8, len: usize) -> WarpPluginBuffer {
    // catch_unwind: panic asla FFI sınırını geçmez; hata JSON zarfına döner.
}
```

- **Dil ve biçim:** Rust 2024; `cargo fmt`, clippy temiz; yeni bastırma/stub
  yok. Plugin crate'i ve Station host'u ayrı Cargo paketleri/lockfile'larıdır;
  ikisi de repodaki toolchain ile derlenir.
- **ABI:** Export'lar `warp_plugin_` önekli, C çağrı kuralına uygun ve
  `#[unsafe(no_mangle)]`; tüm FFI struct'ları `#[repr(C)]`. Panic sınırı ve
  bellek sahipliği (buffer'ı plugin ayırır, host aynı kütüphanenin
  `warp_plugin_free`'siyle bırakır) yorumlanır. Host request/response JSON'unu
  UI thread'inde değil worker'da işler.
- **JSON:** Tüm anahtarlar `snake_case`; blok türleri `type` ile ayrılır;
  bilinmeyen blok/alan/effect kapalı biçimde reddedilir. Native ekran ve effect
  modelleri `deny_unknown_fields` kullanır. Hata mesajları kullanıcıya
  gösterilebilir, tip hatası `PluginError`.
- **Pomodoro:** Eski `warp-pomodoro` timer/state kodunun davranışı korunur;
  ses/bildirim/effect sınırı net ayrılır: plugin yalnızca veri ve niyet
  döndürür, OS/alert işini Station yapar. Eski pencereye özel ayarlar
  (window mode, always-on-top, bounds, custom sound, volume, reduce motion,
  ring) taşınmaz. UI metinleri İngilizce; spec/dokümanlar Türkçe.
- **UI:** Yeni host kontrolleri mevcut `theme`/`shell`/`warpui-kit` token ve
  bileşenlerini kullanır. `display`/`metrics`/`fields`/`switches`/`section`
  dışında görsel icat edilmez. Her etkileşimli öğede erişilebilir ad ve
  `debug_selector` vardır; yükleme/hata/boş durumlar çizilir; alan düzenlemesi
  tick yenilemesiyle kaybolmaz.
- **Testler:** Davranışı anlatan `snake_case` adlar; scratch `HOME`/dizinler;
  native fixture/build testleri için ortam kilidi; test sırasında gerçek
  `~/.warp` veya internet kullanılmaz. Test sayısı azalmaz; kaldırılan eski
  yüzey testlerinin yerine yeni kapsam eklenir.

## Testing Strategy

- **Core birim testleri (`warp-station-core`):** `library`/`abi_version`
  manifest kuralları (geçerli, eksik/fazla alan, iki runtime türü, desteklenmeyen
  ABI, `window:true` reddi, güvenli olmayan göreli yol), native ekran/effect
  doğrulama (tüm bloklar, bilinmeyen tür/alan, yinelenen id, aralık/boşluk,
  section derinliği), ABI zarfı, buffer sahipliği/hata yolları, ABI sürüm
  uyumsuzluğu, cache kopyası, paket/aktivasyon görünümü ve local Add reddi.
- **Native fixture (entegrasyon/seam):** Test-özel, küçük, bağımsız bir cdylib
  fixture'ı `warp_plugin_call` ile geçerli/bozuk JSON, hata zarfı, bilinmeyen
  effect, gecikme/yanıt ve çağrı sırasını sınar. Test yalnızca fixture
  kütüphanesini yükler; gerçek Pomodoro'yu veya ağ kullanmaz. Fixture,
  platforma özgü `.so`/`.dll` yükleme yolunu da kapsar; Windows'ta aynı smoke
  testi çalıştırılır.
- **Pomodoro crate testleri (`plugins/pomodoro`):**
  - Timer: Start/Pause/Reset/Skip; doğal faz bitişleri; auto-start kombinasyonları;
    Work → Short/Long break → Work; Skip'in oturum yazmaması; Reset'in yalnızca
    fazı sıfırlaması; ayar değişimi sınırlamaları.
  - Gün dönümü/kalıcılık: aynı gün devam (çalışan/duraklayan); önceki günden
    kayıt gelince sıfırlama; gece yarısı kesintisiz oturum; state kenarlarda
    yazımı; temiz shutdown; yeni günde Today/Last 7 days.
  - Ayarlar: varsayılanlar, sınırlar, bilinmeyen alanların korunması,
    geçersiz/aralık dışı değerlerin reddi/sınırlanması; custom ses/volume
    alanlarının olmaması.
  - Ekran/effect: beklenen bloklar, disabled durumları, formatlanmış süre
    (saat dahil), faz etiketleri, bildirim/ses effect'lerinin yalnızca doğal
    faz bitişinde ve ayar açıkken üretilmesi.
  - ABI export'ları doğrudan çağrılarak init/ui/invoke/tick/shutdown/panik
    sınırı test edilir; ayrıca bir platform yükleme smoke testi yapılır.
- **Station probe'ları (headless):** Scratch `HOME` ve paket fixture'ı ile:
  native paketin kurulması/aktivasyonu; rail'de doğru konum/ikon; generic
  native sayfa; tüm blok/control türleri; Start/Pause/Skip/Reset; alan/switch
  invoke ve değerlerin plugin'e gitmesi; tick arka planda çalışırken sayfa
  gizliyken effect'lerin bir kez uygulanması; sayfa görünürken saniyelik
  güncelleme; aynı gün state devamı/yeni gün sıfırı; paket güncelleme ve
  kaldırma halinde shutdown/unload/cache temizliği; hata + Retry; Add plugin'in
  native manifesti reddi; process plugin davranışının regresyona uğramaması.
- **Gerçek plugin entegrasyonu:** En az bir probe, Installer'ın derlediği
  gerçek `plugins/pomodoro` kütüphanesini scratch paketinden yükler; manifest
  `library`/`abi_version`, timer'ın tick ile ilerlemesi, ekranın çizilmesi ve
  gösterge/effect akışı uçtan uca doğrulanır. Gerçek kullanıcı dosyaları
  kullanılmaz.
- **Installer testleri:** Yeni `app` plugin kaynağı çözümü; app checkout
  dışına çıkan path reddi; native Cargo build (fixture crate) ve payload'ın
  yalnızca manifest + kütüphane içermesi; `library`/`abi_version` manifest
  kuralları; `app:warp-pomodoro` uygulama pininin kalkması; kanal publish/
  update/bundle/`packages on/off` akışının native paketle çalışması; eski
  app-backed akış ve süreç plugin'lerinin regresyonu; local Add reddi.
- **Kalite hedefleri:** Her iki repoda fmt/clippy/test/build; test sayısı
  azalmaz; yeni testler atlanmaz; değişen satırlarda %80 coverage hedefi
  (mevcut durumda ölçülmüyor, gate değil). Station sıcak tam suite süresi
  mevcut 90 saniye bütçesini korur; native fixture build/probe gerekiyorsa
  bir kez derlenir.

## Boundaries

- **Always:**
  - Native kütüphaneyi yalnızca Installer'ın kurduğu, manifesti/ABI'si/lisans
    uygun paketten yükle; ABI sürümünü hem manifestten hem export'tan doğrula;
    kütüphaneyi host'un özel kopyasından yükle.
  - Her FFI çağrısını UI thread'i dışında, tek worker'da ve sıralı yap; tüm
    request/response/effect/ekran JSON'unu sıkı doğrula; hata halinde kısmi
    ekran/effect uygulama.
  - Native plugin'in `tick`/`ui`/`invoke` yanıtlarını doğruladıktan sonra
    effect'leri uygula; bildirim/uyarı sesini yalnızca plugin ayarları izin
    verdiğinde ve odak/visibility kapısına takmadan çalıştır.
  - Pomodoro durumunu yeni `plugin-data/pomodoro` klasöründe tut; eski
    `~/.warp/pomodoro` verisini okuma/taşıma/silme; temiz başlangıcı koru.
  - Paket/aktivasyon değişiminde native oturumu güvenli kapat; pencere
    kapanışında zamanlayıcı/iş parçacığı yetimi bırakma; veriyi koru.
  - Süreç plugin'i davranışını, desteklenen diğer yüzeyleri, `warp-station-core`
    gpui'sizliğini ve mevcut tasarım/settings sözleşmelerini koru; iki repoda
    format/lint/test/version kapılarını çalıştır; `CONSTRAINTS.md`'deki kalite
    çizgisini zayıflatma.
  - Eski `PomodoroPage` ve kapı istemcisini kaldır; yerine generic native ekran
    renderer'ını kullan; rail seçicisi ve `WARP_STATION_PAGE=pomodoro`
    davranışını koru.
- **Ask first:**
  - Yeni crate/doğrudan bağımlılık eklemek (`libloading` dahil) veya mevcut
    bağımlılığı yükseltmek; mevcut paket kaydı/kanal şemalarını değiştirmek.
  - Native ABI v1'in sembollerini, JSON zarfını, effect türlerini veya native
    ekran bloklarını bu spec'in ötesine genişletmek; desteklenen ABI sürümünü
    değiştirmek.
  - Üçüncü taraf/yerel native plugin yüklemeye izin vermek, sandbox/imza/izin
    modeli eklemek, aynı plugin'ten çoklu instance veya pencere açmayı
    desteklemek.
  - Diğer Warp uygulamalarını bu sözleşmeye bağlamak; Pomodoro'nun uzak repo
    silme ve kanal temizliği/otomatik app kaldırma operasyonlarını bu spec'e
    eklemek; yeni platform eklemek.
  - Pomodoro'nun etkinleştirme varsayılanını/`enable_pomodoro` geri dönüşünü
    değiştirmek; plugin veri klasörünü veya davranış varsayılanlarını değiştirmek.
- **Never:**
  - Native kütüphaneyi yerel Add plugin akışıyla veya güvenilmeyen bir
    klasörden yüklemek; `library` taşıyan keyfi kodu Station sürecine
    yüklemeye açmak.
  - FFI çağrısını UI thread'inde yapmak; panic'in FFI sınırını geçmesine izin
    vermek; doğrulanmamış ekran/effect'i uygulamak; bilinmeyen blok/effect'i
    sessizce atlamak.
  - Eski `~/.warp/pomodoro` verisini okumak/taşımak/silmek; eski uygulamayı
    veya kapısını yeni Pomodoro sayfası için çalıştırmak; `warp-pomodoro`
    executable'ını geri getirmek; custom ses/volume, ayrı History ekranı,
    reduce-motion, ring veya ayrı pencereyi bu V1'de geri eklemek.
  - Native plugin aktifken tick'i yalnızca sayfa görünürlüğüne bağlamak;
    Station kapanırken `shutdown` çağırmadan kütüphaneyi boşaltmak; plugin
    verisini Installer kaldırmasında silmek.
  - `app:warp-pomodoro` bağımlılığını veya app paketini yeni plugin paketine
    geri koymak; kullanıcının ileride kaldırılabilecek eski app paketini
    otomatik olarak silmek; eski repo/kanal girdilerini bu işin parçası gibi
    sessizce değiştirmek.
  - Testleri azaltmak/atlamak, yeni bastırma veya stub eklemek, gerçek
    `~/.warp`/ağ/gerçek kullanıcı verisiyle test çalıştırmak.

## Success Criteria

- Station reposunda `plugins/pomodoro` Cargo paketi ve manifesti vardır;
  `warp-pomodoro` uygulama kaynağı/kapısı/pencere kodu bu repoya taşınmamıştır;
  eski repo ve app pin'i suite'ten kalkmıştır. Suite `app:warp-pomodoro`
  paketini üretmez; `plugin:pomodoro` yeni native paketi olarak kurulabilir.
- `plugin:pomodoro` manifesti `library` + `abi_version: 1` taşır; `executable`,
  `requires` bağımlılığı ve `window` yoktur. Payload yalnızca `plugin.json` ve
  geçerli platform kütüphanesini içerir. Kurulu paketteki kütüphane regular
  file'dır ve Windows/Linux adları manifest yolundadır.
- Installer, Station reposundaki `plugins/pomodoro` Cargo crate'ini host
  platformu için derler; `build --plugin pomodoro`, kanal publish, suite
  release ve `packages on/off` akışları native paketle çalışır. Daha önceki
  app-backed paket, sürüm artışıyla yeni pakete güncellenir; `app:warp-pomodoro`
  bağımlılığı yoktur.
- Station paketi etkinleştirdiğinde native kütüphaneyi kendi sürecine yükler;
  manifest ve export ABI'si 1'dir. Kütüphane host'un özel kopyasından yüklenir;
  paket güncelleme/kaldırma Station açıkken de dosya kilidi olmadan yansır;
  eski oturum shutdown edilir, veri korunur, yeni sürüm yüklenir.
- Native plugin `init`, `ui`, `invoke`, `tick`, `shutdown` zarfını uygular;
  çağrılar UI thread'ini bloklamadan worker'da sıralanır. Tick aktifken
  yaklaşık saniyede bir çalışır; sayfa gizli/odak dışı olsa da effect'ler
  (bildirim, uyarı sesi) doğru anda ve bir kez uygulanır. Station kapanınca
  timer durur ve state kaydedilir.
- Pomodoro ekranı generic native ekran renderer'ıyla çizilir: Timer section'ı
  Running/Paused, Focus/Short break/Long break, kalan süre, Cycle/Today/Last 7
  days ve Start/Pause/Skip/Reset gösterir; Settings section'ı dört sayısal alan
  ve dört switch'i gösterir. Kontroller mevcut station/kit parçalarını kullanır;
  yalnızca `display`/`metrics`/`fields`/`switches`/`section` host kontrolleri
  yeni eklenir. Eski `PomodoroPage`, "Open Pomodoro", mini kart ve ring yoktur.
- Timer davranışı eski uygulamayla uyumludur: Start/Pause, Reset, Skip, doğal
  faz bitişi, cycle, long-break, auto-start, süre/ayar sınırlamaları. Aynı gün
  içi restart kaldığı yerden devam eder; önceki günden kayıt sıfırlanır;
  Station açıkken gece yarısını geçen oturum sürer. State kenarlarda ve temiz
  shutdown'da yazılır; `history.json` Today/Last 7 days'yi besler.
- Temiz başlangıç: yeni veri klasörü `~/.warp/station/plugin-data/pomodoro/`
  kullanılır; `~/.warp/pomodoro` okunmaz, taşınmaz, silinmez. Eski veri yokmuş
  gibi Today/Last 7 days sıfırdan başlar. Ayarlar/durum/geçmiş plugin'e aittir.
- Rail'de Pomodoro eski konumunda ve timer ikonuyla görünür; `rail-pomodoro`
  seçicisi ve `WARP_STATION_PAGE=pomodoro` davranışı korunur. Plugins
  bölümünde Pomodoro satırı/aktivasyonu çalışır; Suite apps'ta eski Pomodoro
  satırı yoktur. Native manifest yerel Add plugin akışında açık hatayla
  reddedilir; süreç plugin'leri eklenip kullanılmaya devam eder.
- Hatalı manifest/ABI/kütüphane/`init` aktivasyonu bloke eder ve nedenini
  gösterir; çalışma zamanı hataları sayfada açık hata + Retry gösterir, UI'ı
  veya diğer plugin'leri düşürmez. Geçersiz ekran/effect yarım uygulanmaz.
- Tüm testler, clippy, fmt, design-token, version ve doc güncellemeleri
  geçerlidir; test sayısı azalmamıştır; yeni `#[allow]`/stub/atlanmış test
  yoktur. README, `docs/plugins.md`, `docs/agents/settings-schema.md`,
  installer README/delivery dokümanları yeni native plugin, veri yolu ve
  kaldırılan app/veri sözleşmesini doğru anlatır.

## Out of Scope (Deferred)

- Üçüncü taraf native plugin'ler, sandbox, izin listesi, imza veya yerel
  native plugin kurulumu; Add plugin'in native desteği.
- Diğer Warp uygulamalarının native plugin altyapısını uygulaması (sözleşme
  genel tasarlanır; bu işte yalnızca Pomodoro/Station uygulanır).
- Aynı plugin'ten çoklu instance, native plugin'in kendi penceresini açması,
  `open_window` benzeri pencere yetenekleri.
- `app:warp-pomodoro` app paketinin/uzak reposunun otomatik kaldırılması veya
  daha önce yayınlanmış kanallardaki eski app/plugin girdilerinin toplu
  temizliği; mevcut kurulumlarda eski uygulama paketinin otomatik silinmesi.
  (Bunlar ayrı Installer/yayın/repo operasyonlarıdır.)
- Eski `~/.warp/pomodoro` verisinin okunması, taşınması veya silinmesi;
  kullanıcıya geçiş sihirbazı.
- Custom ses dosyası, ses seviyesi, ayrı History ekranı, reduce-motion ayarı,
  ring animasyonu, mini kart, always-on-top, ayrı Pomodoro penceresi, masaüstü
  kısayolu/CLI'sı ve kapı protokolü.
- Pomodoro'nun dışındaki mevcut yüzeylerde (SnapIt, Notes, Tools, app-backed
  başka bir adapter) davranış değişikliği; süreç plugin protokolünün
  genişletilmesi.
- Farklı bir plugin paketleme/sıkıştırma biçimi, yeni platform, yeni bir
  paket kaydı/kanal manifesti şeması veya native plugin'ler için ayrı bir
  mağaza/başvuru akışı.
- Windows/Linux dışında destek.

## Open Questions

Yok. Bu delta niyet görüşmesinde onaylanan kararları ve bunların zorunlu
teknik sonuçlarını yazılı hale getirir; uygulama sırasında yeni bir ürün kararı
gerekirse önce bu spec güncellenir. Özellikle host cache kopyası, Installer'ın
native kütüphaneyi Station app checkout'undan derlemesi ve gece yarısı
kesintisiz oturumun sıfırlanmaması bu spec'in onayına tabidir.
