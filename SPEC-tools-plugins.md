# Spec Delta: Tools Plugin'leri

Durum: onaylandı ve uygulandı (2026-12-27)
Tarih: 2026-12-27
Capability map: [spec/capability-map-tools-plugins.md](spec/capability-map-tools-plugins.md)
Dayandığı spec'ler: [SPEC.md](SPEC.md) (plugin V1), [SPEC-installer-packages.md](SPEC-installer-packages.md) (Installer'a ait kurulum), [SPEC-pomodoro-native-plugin.md](SPEC-pomodoro-native-plugin.md) (native runtime ve Pomodoro taşıması)

Bu delta, Station'ın Tools bölümündeki beş yerleşik aracı — Formatters,
Clipboard Password, NuGet Package Manager, SnapIt ve Keep Awake — Station
sürecine yüklenen birinci taraf native kütüphane plugin'lerine taşır. Tools
bölümü kalkmaz: etkin tool plugin'lerini listeler ve sayfalarını kendi detay
alanında çizer. Araçlar Settings → Plugins'ten açılır/kapanır ve rail'de ayrı
giriş almaz. Davranışlar kayıpsız korunur; bunun için native ekran/effect
sözlüğü ve manifest gerekli yeni alanlarla genişletilir.

[SPEC.md](SPEC.md) iddiası "SnapIt bu sürümde Tools sayfasında kalır" ve
"Out of Scope (Deferred): SnapIt'ın plugin'e taşınması" bu delta ile değişir;
SnapIt artık bir native plugin'dir. Aynı spec'in "Tools yüzeylerine dokunmak"
sınırı bu delta'nın onayıyla kapsam içine alınmıştır.

## Objective

- Tools bölümündeki beş araç `plugin:formatters`, `plugin:clipboard-password`,
  `plugin:nuget-local`, `plugin:snapit` ve `plugin:keep-awake` paketleri olur;
  her biri Installer ile kurulur/güncellenir ve kaynak kodu bu repoda
  `plugins/<id>` altında kendi Cargo paketi, kendi lockfile'ı ve `plugin.json`
  manifestiyle yaşar.
- Pilot Pomodoro'daki native runtime (`library` + `abi_version: 1`, C ABI,
  private cache kopyası, tek worker, deklaratif ekran) değişmeden kullanılır;
  ekran/effect sözlüğü ve manifest bu araçların ihtiyaç duyduğu yeteneklerle
  geriye uyumlu genişler.
- Tools bölümü bir plugin kabuğu olur: etkin tool plugin'lerini eski sırasıyla
  listeler, seçilenin sayfasını generic plugin sayfasıyla çizer. Tools'un
  rail girişi yerinde kalır; tool plugin'leri rail'e eklenmez.
- Her aracın davranışı korunur: Formatters modları/geçmişi/kopyalama; Clipboard
  Password maskeli alan/iki adımlı temizleme/global Ctrl+Shift+V; NuGet izleyici,
  aktivite günlüğü ve yollar; SnapIt layout önizlemeleri, başlat/durdur, sürüm
  satırı ve otomatik başlatma; Keep Awake aç/kapa ve durumun kalıcılığı.
- Amaç son kullanıcı için şeffaftır: araçlar yerinde kalır, mevcut ayarlar ve
  veriler (şifreli parola, NuGet klasörü, SnapIt otomatik başlatma, Keep Awake
  durumu) taşınır; taze kurulumda beş araç paketleri kurulup desteklenen
  platformdaysa etkindir.
- Başarı: beş araç Windows ve Linux'ta Station içinden çalışır (SnapIt ve Keep
  Awake Windows-only); Installer paketlerini derleyip kanal/suite/`packages`
  akışıyla kurar; eski yerleşik araç kodu kalmaz; tüm kalite kapıları yeşildir.

## Current Behavior

- **Tools bölümü sabit kodludur** ([src/ui/window.rs](src/ui/window.rs)):
  `Tool` enum'u Formatters, NuGet, Clipboard Password, SnapIt ve Keep Awake'i
  sıralar; Windows olmayan platformda SnapIt/Keep Awake yoktur. Her sayfa kendi
  GPUI entity'sidir: `FormattersDrawer`, `ClipboardPasswordDrawer`, `NugetDrawer`,
  `SnapItPage`, `KeepAwakePage` (`src/ui/formatters.rs`,
  `src/ui/clipboard_password.rs`, `src/ui/nuget.rs`, `src/ui/windows_tools.rs`).
  Sol listede her aracın adı ve dinamik ipucu (NuGet "Watching for builds" /
  "Watch is idle", SnapIt "Running"/"Stopped", Keep Awake "On"/"Off") bulunur.
- **Formatters** istemci tarafında dört mod (Base64 Encode/Decode, Snake Case,
  Pascal Case) çalıştırır; altı satırlık mono çok satırlı girişi vardır (Enter
  çalıştırır, Shift+Enter satır sonu); sonuç kutusu ve en yeni önce olmak üzere
  100 satırlık geçmiş gösterir; her geçmiş satırında kopyalama vardır; girdi
  başarılı çalıştırmadan sonra temizlenir. Base64 kodu
  `warp-station-core::clipboard_password` modülündedir.
- **Clipboard Password** aç/kapa anahtarı Station ayarlarındadır
  (`clipboard_password.enable_clipboard_password`); sayfa yalnız switch açıkken
  Tools'ta görünür. Parola `settings.json` içinde Base64 kodlu
  (`encrypted_password`) durur. Sayfa maskeli giriş (göster/gizle), Save, iki
  adımlı Clear (4 sn içinde ikinci tık) ve Copy sunar. Açıkken sistem genelinde
  Ctrl+Shift+V kaydedilir: Linux'ta Hyprland runtime bind'i
  `warp-station --copy-clipboard-password` başlatır, küçük süreç çalışan
  örneğin UNIX soketine ping atar; Windows'ta `RegisterHotKey` kullanılır;
  kopyalama `wl-copy`/ham pano yazımıyla odaktan bağımsız yapılır ve
  `ClipboardHotkey` olayı Station'da toast gösterir
  (`crates/warp-station-core/src/hotkey.rs`, `src/net.rs`,
  `crates/warp-station-core/src/clipboard_password.rs`).
- **NuGet Package Manager** izleyicisi net thread'deki `NugetService`'tedir
  (`crates/warp-station-core/src/nuget.rs`, `src/net.rs`): `dotnet nuget
  locals global-packages --list` ile global klasörü çözer, izlenen klasörü
  1,5 s'de bir tarar, yeni `.nupkg` için global önbellek girdisini siler,
  paketi `<watch>/nugets` altına kopyalar ve aktivite günlüğü tutar. Ayarları
  `nuget_local` bölümündedir (`enable_nuget`, `watch_folder`,
  `nuget_package_filter`, `file_copy_delay_ms`, `count_reset_interval_seconds`).
  Sayfa Watch/Stop, Register source, klasör girişi, Local/Global cache
  yolları, "How it works" kartı ve aktivite günlüğü gösterir.
- **SnapIt** Windows'ta Tools'ta sabittir. Layout'ları `~/.warp/snapit/layouts`
  altından okur (`warp-station-core::snapit::layouts_in`), seçilen layout'u
  oranını koruyarak önizler; motor `warp-snapit.exe --parent <station pid>`
  olarak `warp-station-core::snapit::start/stop` ile başlatılıp durdurulur;
  sürüm satırı `warpui_kit_platform::sibling::version("warp-snapit")` ile
  üretilir. Otomatik başlatma Suite apps'taki
  `snapit.auto_start` anahtarıdır ve Station açılışında `main.rs` uygular.
- **Keep Awake** Windows'ta Tools'ta sabittir; `warp-station-core::keepawake`
  `SetThreadExecutionState` çağırır, durum `keep_awake.enabled` ayarında
  tutulur ve açılışta `main.rs` geri yükler.
- **Native plugin altyapısı** (Pomodoro delta'sı) ekran sözlüğü olarak
  `markdown`, `list`, `status`, `actions`, `display`, `metrics`, `fields`,
  `switches`, `section` bloklarını ve `notify`, `alert` effect'lerini tanır
  (`crates/warp-station-core/src/plugin/native/screen.rs`). `invoke` değeri
  yalnızca null/sayı/bool taşır; metin girişi, seçici, önizleme, günlük ve
  satır aksiyonları yoktur. Manifestte `surface`/`platforms` yoktur; yalnızca
  `pomodoro` rezerve id'dir. Native plugin'ler yalnızca Installer paketlerinden
  gelir ve `plugins.enabled` haritasında açık bir değer yoksa yalnızca Pomodoro
  varsayılan açıktır; diğerleri kapalıdır.
- Native plugin'lerin etkinken arka planda saniyelik `tick` alması, sayfa
  seçilmeden yüklenmesi, private cache kopyası, hata + Retry ve paket
  değişiminde sıcak yenileme zaten vardır.

## New Behavior

### 1. Terimler, kapsam ve değişmeyenler

- **Tool plugin:** manifesti `surface: "tools"` taşıyan plugin. Etkinken rail
  girişi almaz; Tools bölümünün sol listesinde görünür ve sayfası Tools detay
  alanında çizilir. `surface` varsayılanı `"rail"`dır; bu davranış
  değişmez (Pomodoro rail'de kalır).
- **Kapsamdaki paketler ve kimlikler:**

  | Plugin id | Paket | Kaynak crate | Platformlar | `requires` | Kütüphane yolu |
  | --- | --- | --- | --- | --- | --- |
  | `formatters` | `plugin:formatters` | `plugins/formatters` (`formatters`) | linux, windows | — | `lib/libformatters.so`, `lib/formatters.dll` |
  | `clipboard-password` | `plugin:clipboard-password` | `plugins/clipboard-password` (`clipboard_password`) | linux, windows | — | `lib/libclipboard_password.so`, `lib/clipboard_password.dll` |
  | `nuget-local` | `plugin:nuget-local` | `plugins/nuget-local` (`nuget_local`) | linux, windows | — | `lib/libnuget_local.so`, `lib/nuget_local.dll` |
  | `snapit` | `plugin:snapit` | `plugins/snapit` (`snapit`) | windows | `app:warp-snapit` | `lib/snapit.dll` |
  | `keep-awake` | `plugin:keep-awake` | `plugins/keep-awake` (`keep_awake`) | windows | — | `lib/keep_awake.dll` |

  Görünen adlar ve açıklamalar (Tools listesinde ad + açıklama görünür):

  | id | `name` | `description` |
  | --- | --- | --- |
  | `formatters` | Formatters | Base64 and case conversion |
  | `clipboard-password` | Clipboard Password | One stored password |
  | `nuget-local` | NuGet Package Manager | Watch a folder for .nupkg builds |
  | `snapit` | SnapIt | Snap windows into zone layouts |
  | `keep-awake` | Keep Awake | Holds the system and the display awake |

  Paket sürümleri bağımsızdır ve `1.0.0` ile başlar; `scripts/version.py`
  `plugins/` klasörünü zaten Station sürüm artışından muaf tutar. Pomodoro
  (`2.0.0`) değişmez.
- **Native sözleşme:** C ABI ve ABI sürümü **1** kalır; yeni sembol yoktur.
  Aşağıdaki blok/effect/parametre eklemeleri JSON sözlüğünün geriye uyumlu
  genişlemesidir: eski ekranlar hâlâ geçerlidir, Pomodoro kodu değişmez.
  Süreç plugin'i protokolü (`PluginView`: dört blok) değişmez; yeni bloklar ve
  effect'ler yalnızca native ekranda geçerlidir. `surface: "tools"` her iki
  runtime için geçerlidir: süreç plugin'i de Tools listesinde görünebilir ve
  mevcut `PluginPage`'iyle çizilir; beş birinci taraf araç native'tir.
- **Sahiplik sınırları değişmez:** paketleri Installer kurar/kaldırır
  (`~/.warp/packages.json`); aktivasyon Station'ındır (`plugins.enabled`);
  Tools'ta kurulum veya marketplace yoktur. Native plugin'ler yine yalnızca
  Installer paketlerinden gelir; yerel Add plugin native manifesti reddetmeye
  devam eder.
- **Platform işi plugin'de, UI ve kısayol host'ta:** beş araç güvenilir
  birinci taraf native kütüphanelerdir. NuGet'in `dotnet` çağrıları ve izleme
  döngüsü, SnapIt motor sürecinin başlatılması/durdurulması ve layout/sürüm
  okuması, Keep Awake'in Windows çağrısı ve pano yazımı plugin crate'lerinde
  kalır (Pomodoro'nun saf veri/mantık ilkesi korunur; önceki yerleşik kod
  buraya taşınır). Station host'u yeni UI bloklarını çizer, `toast` ve `hotkey`
  effect'lerini uygular, Ctrl+Shift+V'nin sistem kaydını ve
  `--copy-clipboard-password` ping yolunu yönetir. Böylece pano yazımı, motor
  başlatma ve uyanık tutma gibi başarısızlığı kullanıcıya yansıması gereken
  işlemlerin sonucunu plugin bilir ve ekranını doğru gösterir.

### 2. Manifest, paketler ve Installer

**`plugin.json` ek alanları** (`schema_version: 1` kalır; bilinmeyen üst düzey
alanlar yine yok sayılır):

- `surface`: opsiyonel, `"rail"` (varsayılan) veya `"tools"`. Başka değer
  açık hatayla reddedilir. `"tools"` etkin plugin'in rail girişi almamasını ve
  Tools listesinde görünmesini sağlar. `window: true` hâlâ yalnızca süreç
  plugin'lerine aittir ve native manifestte reddedilir.
- `platforms`: opsiyonel, boş olmayan, benzersiz `"linux"`/`"windows"`
  dizisi; yoksa iki platform. Bilinmeyen platform, boş liste veya yinelenen
  değer reddedilir.
  - Geçerli platform `platforms` içindeyse `executable`/`library` için geçerli
    platform anahtarı bugünkü gibi zorunludur.
  - Geçerli platform listede değilse manifest yine ayrıştırılabilir (geçerli
    platform runtime anahtarı aranmaz) ama aktivasyon açık nedenle bloke
    edilir: `plugin '<id>' is not available on <platform>`. Kurulu kayıt varsa
    Settings → Plugins satırı bu nedenle bloke görünür.
  - Installer, `platforms` geçerli hedef platformu içermeyen plugin'i o
    platform için derlemez, paketlemez, kanal/suite manifestine koymaz; bu
    uygulamalardaki `linux_skip`/`windows_skip` davranışının eşdeğeridir.
    Açık `warp-installer build --plugin <name>` ise hedef platform destekli
    değilse net hatayla döner. `packages on plugin:snapit` Linux'ta paket
    bulunamaz/uygunsuz hatası verir.
- **Rezerve id'ler:** `pomodoro`, `formatters`, `clipboard-password`,
  `nuget-local`, `snapit`, `keep-awake`. Yerel Add plugin bu id'lerle plugin
  eklemeyi (ör. `pomodoro` gibi) açık hatayla reddeder; bu paketler yalnızca
  Installer'dan gelir.

**Paket içerikleri:**

```json
{
  "schema_version": 1,
  "id": "clipboard-password",
  "name": "Clipboard Password",
  "description": "One stored password",
  "version": "1.0.0",
  "surface": "tools",
  "library": {
    "linux": "lib/libclipboard_password.so",
    "windows": "lib/clipboard_password.dll"
  },
  "abi_version": 1
}
```

```json
{
  "schema_version": 1,
  "id": "snapit",
  "name": "SnapIt",
  "description": "Snap windows into zone layouts",
  "version": "1.0.0",
  "surface": "tools",
  "platforms": ["windows"],
  "requires": ["app:warp-snapit"],
  "library": { "windows": "lib/snapit.dll" },
  "abi_version": 1
}
```

(`keep-awake` aynı biçimde `platforms: ["windows"]`, `requires` yok,
`lib/keep_awake.dll`; `formatters` ve `nuget-local` iki platformlu ve
bağımlılıksız.)

- Her crate `plugins/<id>/` altında tam bir Cargo paketidir: `Cargo.toml`
  (tek `cdylib` hedefi; test için `rlib` de üretilebilir), kendi `Cargo.lock`,
  `plugin.json`, `src/**` ve testler. Station workspace üyesi değildir; gpui,
  `warp-station` binary'si veya `warpui-kit-*` bağımlılığı taşımaz. Yalnızca
  `serde`/`serde_json` ve standart kütüphane kullanılır; yeni harici crate
  eklenmez (Base64 ve case dönüşümleri kendi kopyalarıyla ve bilinen vektör
  testleriyle gelir). Testlerde gerçek `~/.warp` veya ağ kullanılmaz.
- Installer `suite.toml`'a beş `[plugins.<id>]` girdisi eklenir; hepsi
  `app = "warp-station"`, `path = "plugins/<id>"` kaynağını kullanır
  (`requires` manifestle birebir aynı; SnapIt için
  `["app:warp-snapit"]`). Native build, payload (`plugin.json` + geçerli
  platform kütüphanesi), fingerprint, kanal publish, suite bundle ve
  `packages on/off` akışları Pomodoro'daki yolu izler. Linux'ta suite/kanal
  yalnızca `formatters`, `clipboard-password`, `nuget-local` paketlerini
  üretir; Windows'ta beşi.
- `app:warp-snapit` uygulama paketi ve Windows-only davranışı korunur; SnapIt
  plugin'i ona bağımlıdır (paket kaldırılınca plugin bloke olur).

### 3. Native ekran ekleri (ABI 1)

Ekran hâlâ `{"blocks": [...]}` biçimindedir ve hâlâ kapalı bir sözlüktür:
bilinmeyen blok/alan, eksik zorunlu alan, geçersiz değer veya yinelenen/boş
etkileşim id'si **tüm** ekranı reddeder. `section` tek seviye kuralı ve mevcut
dokuz blok değişmez. Aşağıdaki bloklar eklenir:

Etkileşim id'leri (`actions`, `fields`, `switches`, yeni `inputs`, `choices`,
`gallery`, `rows`, `header_actions`) tek bir ad alanını paylaşır; boş olamaz,
yinelenemez.

#### `header_actions` (ekranın isteğe bağlı üst alanı)

`NativeScreen`'e opsiyonel `header_actions: []` eklenir; her öğe `actions`
blokundaki öğeyle aynıdır (`id`, `label`, `kind?`, `disabled?`). Host bunları
sayfa başlığının yanında (Pomodoro sayfasındaki başlık alanıyla aynı yerde),
busy göstergesiyle birlikte çizer; tıklama `invoke`'dur ve id'ler ortak ad
alanındadır. Boş/yoksa başlıkta aksiyon yoktur. Eski ekranlar (Pomodoro)
etkilenmez.

```json
{
  "blocks": [],
  "header_actions": [
    { "id": "run", "label": "Run", "kind": "primary" }
  ]
}
```

#### `inputs`

```json
{
  "type": "inputs",
  "items": [
    {
      "id": "text",
      "label": "Input",
      "value": "hello world",
      "kind": "multiline",
      "placeholder": "Paste text…",
      "rows": 6
    },
    {
      "id": "password",
      "value": "",
      "kind": "password",
      "mask_toggle": true
    }
  ]
}
```

| Alan | Kural |
| --- | --- |
| `id` | Zorunlu, ortak ad alanında |
| `value` | Zorunlu string; gösterilen güncel metin |
| `label` | Opsiyonel; yoksa etiketsiz alan |
| `kind` | Opsiyonel: `"text"` (varsayılan), `"multiline"`, `"password"` |
| `placeholder` | Opsiyonel |
| `rows` | Yalnızca `multiline` ile geçerli; 1..=20 tam sayı, varsayılan 6 |
| `mask_toggle` | Yalnızca `password` ile geçerli boolean, varsayılan `false` |

- **Gönderim:** Tek satırlı ve password alanı Enter'da; `multiline` alan Enter'da
  gönderir, Shift+Enter yeni satır ekler. Gönderim, alanın id'si ve o anki metin
  string değeriyle (`value`) `invoke`'tur. Blur `invoke` göndermez; gönderilmemiş
  değişiklik plugin'in son değerine geri döner. Busy sırasında tüm alanlar
  devre dışıdır.
- **Diğer aksiyonlara güncel metin:** Ekranda `inputs` varken host, her
  `invoke`'a opsiyonel `"inputs": {"<alan-id>": "<o anki metin>"}` haritasını
  ekler (tüm input alanlarının güncel metni). Böylece kullanıcı alanı
  göndermeden üstteki Run/Save/Start Watch gibi bir aksiyona basarsa plugin
  güncel metni görür. Bu harita bulunmayan eski plugin'lere alan hiç
  gönderilmez (Pomodoro'nun sıkı `invoke` ayrıştırması etkilenmez). Mevcut
  `value` alanı yalnızca input commit'inde string taşır; `NativeActionValue`
  `Text(String)` kazanır.
- **Eşitleme:** Sayısal `fields` mantığına paraleldir: odaklı/değiştirilmiş
  alan arka plan `tick`iyle ezilmez; busy değildir ve kullanıcı düzenlemiyorsa
  metin plugin'in döndürdüğü `value`'ya eşitlenir. Gönderim sonrası plugin'in
  döndürdüğü `value` o alana uygulanır (ör. Run'dan sonra girdiyi temizlemek);
  alan yeniden düzenlenmeye başladıysa korunur.
- **Çizim:** `text` tek satır `InputState`; `multiline` mono, `rows` satırlı
  yükseklik (Formatters'ta eski 6 satır/126 px); `password` maskeli
  `InputState` ve `mask_toggle` açıksa göster/gizle düğmesi. Değerin kendisi
  güvenilir host↔plugin JSON zarfında açık gider, günlüğe yazılmaz.
- **Erişilebilirlik/selector:** `native-input-<id>`, `native-block-inputs-<n>`;
  etiket varsa alanın erişilebilir adı odur.

#### `choices`

```json
{
  "type": "choices",
  "style": "segmented",
  "items": [
    { "id": "mode-base64-encode", "label": "Base64 Encode", "selected": true },
    { "id": "mode-base64-decode", "label": "Base64 Decode" },
    { "id": "mode-snake", "label": "Snake Case" },
    { "id": "mode-pascal", "label": "Pascal Case" }
  ]
}
```

- `style?`: `"segmented"` (varsayılan, kitin mevcut segmented denetimi) veya
  `"list"` (sakin liste satırları).
- `items`: `id` (ortak ad alanı), `label` (zorunlu), `description?`,
  `selected?`. En fazla bir öğe seçili olabilir; birden fazlası ekranı reddeder.
- Tıklama `invoke {action: "<item id>", value: null}` gönderir; seçim durumu
  plugin'in döndürdüğü ekrandan gelir.

#### `gallery` ve `diagram`

```json
{
  "type": "gallery",
  "items": [
    {
      "id": "layout-0",
      "label": "Two",
      "selected": true,
      "figure": {
        "width": 100,
        "height": 50,
        "rects": [{ "x": 50, "y": 0, "width": 0, "height": 50 }]
      }
    }
  ]
}
```

- `gallery.items`: `id` (ortak ad alanı), `label` (zorunlu), `description?`,
  `selected?` (en fazla bir seçili), `figure?`.
- `figure` / `diagram` geometrisi: `width`/`height` sıfırdan büyük sonlu sayı;
  `rects` en çok 64 öğe; her dikdörtgende `x`, `y` ≥ 0, `width`, `height` ≥ 0
  ve hepsi sonlu sayı. Geçersiz geometri ekranı reddeder.
- `gallery` seçilebilir kart/parmak izi şeridi çizer: `figure` varsa oranını
  koruyan küçük önizleme (esi ~52×30), ad ve seçili vurgusu; tıklama
  `invoke {action: "<item id>", value: null}`.
- `diagram` bloğu aynı geometriyi tek başına büyük önizleme olarak çizer
  (en fazla 720×400'e sığdırılır, en-boy oranı korunur; boş `rects` yalnızca
  çerçeveyi gösterir). Eski SnapIt önizlemesinin zemin/çerçeve/çizgi görünümü
  kit token'larıyla korunur.

#### `log`

```json
{
  "type": "log",
  "lines": ["▶ Watching '/src/pkg' for new packages..."],
  "empty": "No activity yet — start the watch and build something."
}
```

- `lines`: string dizisi; ilk öğe en yeni (yeniden sıralama host'ta yapılmaz).
- `empty?`: dizinin boş olduğu durumda gösterilecek metin.
- Host monospace, kaydırmalı, azami yüksekliği sınırlı bir kutu çizer; satırlar
  tek satır ve yatay taşmaz. NuGet aktivite günlüğü ve Formatters'ın sonuç
  kutusu için kullanılır (Formatters'ta `empty: "Result appears here."`).

#### `rows`

```json
{
  "type": "rows",
  "items": [
    {
      "id": "history-0",
      "title": "aGVsbG8gd29ybGQ=",
      "tone": "neutral",
      "action": "history-use-0",
      "buttons": [{ "id": "history-copy-0", "label": "copy" }]
    }
  ]
}
```

- `items`: `id` (zorunlu, bu blok içinde benzersiz; ortak ad alanıyla da
  çakışamaz), `title` (zorunlu), `subtitle?`, `badge?`, `tone?` (mevcut
  `PluginTone`), `selected?`, `action?`, `buttons?`.
- `action` ve her button `id`'si ortak ad alanındadır; boş olamaz, yinelenemez.
  Satıra tıklama `action` varsa `invoke {action, value: null}`; düğmeye tıklama
  kendi id'siyle aynı biçimde çağırır. `buttons` öğeleri `{id, label, disabled?}`.
- Host sakin satır düzenini, sağdaki küçük metin düğmelerini, `selected`
  vurgusunu ve `title`'ı tek satır (taşma gizli) çizer. `list` bloğu
  değişmeden kalır (tek eylemli satırlar).

Mevcut bloklar yerinde kullanılır: `status` durum satırı, `actions` gövde
düğmeleri, `metrics` etiket/değer yol satırları, `switches` onay kutuları,
`section` kartlar/bölümler (bir seviye), `markdown` açıklama metinleri.

### 4. Native effect ekleri (ABI 1)

`notify` ve `alert` aynen kalır. Aşağıdakiler eklenir; effect'ler yine yanıtın
tamamı doğrulandıktan sonra sırayla uygulanır, bilinmeyen effect tüm yanıtı
reddeder:

| Effect | JSON | Host davranışı |
| --- | --- | --- |
| `toast` | `{"type":"toast","message":"...","kind?":"info"\|"success"\|"error"}` | Station'ın uygulama içi bildirim alanında (eski araç sayfalarının toast'ları) mesaj gösterir; `kind` varsayılanı `info`. Sayfa seçili olmasa da uygulanır. Masaüstü bildirimi değildir, odak kapısına takılmaz. |
| `hotkey` | `{"type":"hotkey","action":"hotkey-copy","enabled":true}` | Bu plugin için sistem genelindeki Ctrl+Shift+V'yi kollar/bırakır. `enabled: true` gönderilen `action` id'sini bu plugin'e bağlar; tetiklendiğinde host plugin'e `invoke {action, value: null}` yollar, dönen ekranı uygular ve effect'lerini çalıştırır. `enabled: false` ya da plugin oturumunun bitmesi (devre dışı, kaldırma, çökme, çıkış) kollamayı kaldırır. Aynı anda en fazla bir plugin kollar; ikinci plugin'in kollaması reddedilir ve host hata toast'ı gösterir. Kayıt başarısızlığı (ör. Hyprland yok) host hata toast'ıyla bildirilir. |

- **Tek yönlü sonuçlar:** `toast` dışında kalan platform eylemleri artık effect
  değildir; plugin'ler bunları kendileri yapar (bkz. Bölüm 1). Bu, pano yazımı,
  SnapIt başlatma ve Keep Awake açma gibi işlemlerin hata sonucunu plugin'in
  ekranına (ör. "Stopped" + hata toast'ı) doğru yansıtmasını sağlar.
- **Kısayol yolu korunur:** Linux'ta Hyprland runtime bind'i hâlâ
  `warp-station --copy-clipboard-password` çalıştırır ve bu kısa süreç,
  logging/GPUI başlamadan çalışan örneğin UNIX soketine ping atar; Windows'ta
  `RegisterHotKey` kullanılır. Eski farkla, tetikleyici artık kopyayı kendisi
  yapmaz: çalışan Station kollanan plugin aksiyonunu çağırır; plugin pano
  yazımını yapar ve `toast` effect'iyle mesajı verir. Kollama plugin
  etkinleşince (efekt geldiğinde) kurulur ve devre dışı bırakılınca hemen
  kaldırılır; "bir sonraki açılışta devreye girer" kısıtı ortadan kalkar.
- `hotkey` effect'i kabul edilmişse plugin `invoke` içinde odak dışında da
  çağrılabilir; plugin kopyalama kodunun odağa bağlı olmaması gerekir
  (Linux `wl-copy`, Windows ham pano yazımı).

### 5. Host: Tools bölümü, etkinleştirme, ayarlar ve tohumlama

#### Tool plugin'lerini listeleme

- Tools bölümü (`Section::Tools`, rail girişi `rail-tools`) korunur. Sol liste
  artık sabit `Tool` enum'u değil, **etkin** (`PluginActivation::Active`) ve
  `surface: "tools"` manifestli plugin'lerdir. Sıra: birinci taraf beş araç
  eski sırasıyla (**Formatters, Clipboard Password, NuGet Package Manager,
  SnapIt, Keep Awake**), ardından diğer tool plugin'leri kanonik paket id
  sırasıyla. Platformda kurulu/destekli olmayan plugin listede yoktur.
- Satır plugin'in `name`'ini, altında `description`'ını gösterir (eski dinamik
  ipucu — "Watching for builds", "Running", "On" — artık sayfadaki `status`
  bloğunda yaşar; bilinçli küçük bir değişikliktir). Satır selector'ı
  `tool-<plugin-id>`'dir (`tool-formatters` eski adıyla korunur); seçili satır
  vurgulanır.
- Seçim: ilk açılışta ilk etkin araç seçilir; kullanıcı seçimi Tools içinde
  korunur. Seçili plugin devre dışı kalır/package kaldırılır/bloke olursa seçim
  listedeki ilk etkin araca düşer; hiç araç yoksa liste "No tools enabled"
  gösterir ve detay "No tools enabled — install or enable tool plugins in
  Settings → Plugins." boş durumunu çizer.
- Detay, seçili plugin'in sayfasını çizer: native plugin için
  `NativePluginPage` (başlık + açıklama + `header_actions` + busy/Retry +
  bloklar), süreç plugin'i için mevcut `PluginPage`. Sayfa Tools detay
  kabının (`tool-page` selector'ı korunur) içindedir; hero/başlık düzeni
  plugin sayfasının kendisine aittir. Sayfa yalnızca Tools bölümü seçili,
  pencere etkin ve görünürken yerel önbellek poll'unu sürer; plugin oturumu
  etkinken arka planda tick almaya devam eder.
- Birden fazla tool plugin'inin sayfa entity'si Tools içinde önbellekte tutulur;
  araç değiştirmek gönderilmemiş alan düzenlemesini/kaydırma konumunu
  sıfırlamaz. Packagedan çıkan/bloke olan plugin'in entity'si düşürülür.
  Listeden bir araç seçildiğinde native plugin için `ui` istenir (SnapIt
  layout'ları bu istekte yeniden okunur).
- `WARP_STATION_TOOLS_OPEN=formatters|nuget|clipboard|snapit|keep-awake` eski
  değerleri korunur ve karşılık gelen plugin id'sine eşlenir (`nuget` →
  `nuget-local`, `clipboard` → `clipboard-password`); hedef araç etkin değilse
  ilk etkin araç seçilir. `WARP_STATION_PAGE=tools` Tools'u açar.
- Tool plugin'leri rail'e eklenmez; `rail_plugins` yalnızca `surface: "rail"`
  (varsayılan) plugin'leri döndürür. Pomodoro rail'deki yerini, ikonunu ve
  korunan davranışını korur.

#### Etkinleştirme varsayılanları ve eski ayarlar

- `plugins.enabled.<id>` açık bir `true`/`false` her zaman kazanır. Yoksa,
  aşağıdaki eski anahtar **dosyada mevcutsa** o değer kullanılır; o da yoksa
  beş tool plugin'i için varsayılan **etkin**tir (paket kurulu, sağlıklı,
  gereksinimleri ve platformu uygunsa). Pomodoro'nun kuralı değişmez.
- Eski ayar bölümleri (`nuget_local`, `clipboard_password`, `snapit`,
  `keep_awake`) `pomodoro` gibi opsiyonel **legacy** alanlara dönüşür
  (`Option<T>`, `skip_serializing_if = "Option::is_none"`): yalnızca dosya
  zaten taşıyorsa okunur, temiz bir dosyaya yazılmaz. Böylece yeni kurulumda
  bölüm hiç yoktur ve varsayılan "etkin" işler; mevcut dosyada kullanıcının
  eski tercihi korunur. Eski bölümlerin içindeki bilinmeyen alanlar korunur.
- Etkinleştirme fallback'i (yalnızca `plugins.enabled.<id>` yokken ve ilgili
  bölüm dosyada varsa):

  | Plugin | Eski etkinleştirme anahtarı |
  | --- | --- |
  | `clipboard-password` | `clipboard_password.enable_clipboard_password` |
  | `nuget-local` | `nuget_local.enable_nuget` |
  | `formatters` | — (varsayılan etkin) |
  | `snapit` | — (varsayılan etkin; yalnız Windows paketi) |
  | `keep-awake` | — (varsayılan etkin; yalnız Windows paketi) |

- **İlk açılış tohumlaması:** Bir tool plugin'i ilk kez etkinleşirken kendi
  `plugin-data/<id>/settings.json` dosyası yoksa Station (host) eski Station
  ayarlarından okuduğu veriyi plugin'in ayar dosyasına bir kez atomik olarak
  yazar; yazma başarılıysa tükettiği eski veri alanlarını Station ayarlarından
  temizler (etkinleştirme bool'ları fallback için kalır):

  | Plugin | Tohumlanan eski değerler | Plugin ayar dosyası (`schema_version: 1`) |
  | --- | --- | --- |
  | `formatters` | — | kalıcı ayar yok |
  | `clipboard-password` | `clipboard_password.encrypted_password` | `{"schema_version":1,"encoded_password":"<base64>"\|null}` |
  | `nuget-local` | `watch_folder`, `nuget_package_filter`, `file_copy_delay_ms`, `count_reset_interval_seconds` | `{"schema_version":1,"watch_folder":null\|"...","filter":"*.nupkg","file_copy_delay_ms":2000,"count_reset_interval_seconds":60}` |
  | `snapit` | `snapit.auto_start` | `{"schema_version":1,"auto_start":false}` |
  | `keep-awake` | `keep_awake.enabled` | `{"schema_version":1,"enabled":false}` |

  Tohumlama yalnızca dosya yokken yapılır (tekrar açılışta kullanıcı verisi
  ezilmez); yazma başarısızsa eski alanlar silinmez ve plugin varsayılanlarla
  açılır. Eski veri yoksa plugin varsayılanları: clipboard'da parola yok;
  NuGet'te `watch_folder` null, filtre `*.nupkg`, kopyalama gecikmesi 2000 ms,
  sayaç pencere 60 sn; SnapIt otomatik başlatma kapalı; Keep Awake kapalı.
- **Settings UI:** Settings → Plugins beşini de diğer plugin'ler gibi
  (ad, sürüm, gereksinimler, anahtar, bloke nedeni) listeler; anahtar
  `plugins.enabled.<id>` yazar ve native oturumu başlatır/durdurur. Eski
  **"Enable Clipboard Password"** satırı ve Suite apps'taki **"Start SnapIt
  automatically"** satırı kaldırılır (SnapIt otomatik başlatma artık SnapIt
  plugin sayfasındaki bir switch'tir; Suite apps Notes satırı değişmez).
  Eski bölümler arayüzde görünmez.
- Tool plugin'leri etkinleştirildiklerinde hemen yüklenir (`init`, ilk `ui`,
  arka plan tick'i); sayfalarının açılmasını beklemez. Devre dışı bırakma,
  kaldırma, paket değişimi ve çıkış sırasında normal native yaşam döngüsüyle
  (`shutdown`, unload, cache temizliği) kapanırlar; plugin verileri korunur.
  Plugin oturumu durunca ona bağlı platform durumu temizlenir (kısayol
  kollaması kaldırılır; plugin shutdown'ında SnapIt motoru durdurulur).

### 6. Beş tool plugin'inin davranışı

Aşağıdaki davranışlar mevcut uygulamadan korunur; ekranlar yukarıdaki native
bloklardan kurulur, metinler İngilizce ve mevcut metinlerdir.

#### `plugin:formatters`

- **Durum:** Bellekte, oturum boyunca: mevcut mod, güncel metin, son sonuç,
  geçmiş (en yeni önce, önceki 100 satır). Kalıcı ayar yoktur; Station
  kapanınca geçmiş kaybolur (bugünkü gibi).
- **Ekran:** `header_actions`: `run` (Run, primary; her zaman tıklanabilir — plugin kullanıcının henüz gönderilmemiş metnini yalnız `invoke` anında `inputs` haritasıyla görür; boş metinle Run hiçbir şey yapmaz).
  Bloklar: mod için `choices` (`segmented`, dört seçenek; mod id'leri
  `mode-base64-encode`, `mode-base64-decode`, `mode-snake`, `mode-pascal`),
  `inputs` (`multiline`, 6 satır, placeholder "Paste text…", mono, değer güncel
  metin), sonuç için `log` (satırlar = sonuç satırları; boşken "Result appears
  here."), geçmiş doluysa başlık `markdown`/`status` "Recent" eşliğinde `rows`
  ve `actions` içinde "Clear history" (secondary). Geçmiş `rows` öğesi:
  orta kısımdan 48 karaktere kısaltılmış değer (`a…z` biçimi) `title`;
  `action: history-use-<n>` değeri girdiye geri yükler; `buttons`:
  `history-copy-<n>` "copy" düğmesi değeri panoya yazar ve "Copied to
  clipboard" toast'ı gösterir.
- **Çalıştırma:** `run` aksiyonu ya da `text` input'unun Enter'ı güncel metni
  (invoke'taki `inputs.text`) alır; boş/yalnız boşluk ise hiçbir şey yapmaz.
  Her boş olmayan satır ayrı dönüştürülür, sonuçlar satır sonuyla birleştirilir
  (boş satırlar atlanır):
  - Base64 Encode: `text`'in UTF-8 baytlarının standart, dolgulu Base64'ü;
  - Base64 Decode: satır trim edilip çözülür; geçersiz karakterde satır için
    `[Invalid Base64: <satır>]` hatası; UTF-8 olmayan baytlar yerine koyma
    karakteriyle yazılır;
  - Snake Case: büyük harf öncesine (ilk karakter hariç) `_`, boşluk ve `-`
    yerine `_`, diğer karakterler aynen; harfler küçültülür;
  - Pascal Case: boşluk, `_`, `-` sonrası ve ilk karakter büyük; diğer harfler
    küçük.
  Başarıda sonuç gösterilir, sonuç satırları geçmişe (en yeni önce, toplu
  sıra korunarak) eklenir, 100'e kırpılır, girdi temizlenir (plugin ekranda
  `value: ""` döndürür); hatada sonuç kutusunda hata metni görünür, geçmiş ve
  girdi değişmez. Mod değiştirmek metni/geçmişi silmez.
- Base64 kodu plugin crate'inde kendi başına bulunur; bilinen test vektörleri
  (alphabet/padding/boş/geçersiz ve UTF-8 dışı baytlar) korunur. Geçmiş
  kopyalama Linux'ta `wl-copy`, Windows'ta ham pano yazımıyla yapılır.

#### `plugin:clipboard-password`

- **Veri:** `plugin-data/clipboard-password/settings.json`:
  `{"schema_version":1,"encoded_password":"<base64>"|null}`. Düz metin diske
  yazılmaz; dosya bozuk/farklı şemalıysa "kayıtlı parola yok" sayılır.
- **Ekran:** `header_actions`: `copy` (Copy, primary, kayıtlı parola yoksa
  disabled). Bloklar: `inputs` (id `password`, `kind: "password"`,
  `mask_toggle: true`, `value: ""`, kayıtlı parolaya göre placeholder "Stored —
  type a new password" ya da "Type your password here…"), gövde `actions`
  içinde `save` ("Save Password", secondary; her zaman tıklanabilir, boş tık
  status "Please enter a password" gösterir), `clear-stored` ("Clear Stored
  Password", ikinci adımda "Confirm clear?"; kayıtlı yoksa disabled görünür ve
  tıklanamaz), `status` (durum satırı) ve
  `markdown` (sabit açıklama: "Ctrl+Shift+V copies the stored password
  system-wide while Warp Station runs (focused-only where the OS refuses a
  global grab).").
- **Save:** input Enter'ı ya da `save` aksiyonu güncel metni (`inputs.password`)
  trim eder; boşsa status "Please enter a password"; değilse Base64 koda çevirip
  dosyaya yazar, girdiyi temizler (ekran `value: ""`), iki adımlı clear'ı
  sıfırlar, status "Password saved successfully! Use Ctrl+Shift+V to paste
  it.", toast "Password saved" (success).
- **Copy:** kayıtlı varsa kodu çözer, panoya yazar (Linux `wl-copy`, Windows ham
  yazım; odak dışında da çalışır) ve "Password copied to clipboard" toast'ı
  gösterir; kayıtlı yoksa "No password stored"; pano yazımı başarısızsa hata
  toast'ı (ör. Linux'ta wl-copy yoksa "Clipboard copy failed (wl-copy not
  installed)").
- **Clear:** ilk tık `clear-stored` aksiyonu 4 saniyelik onay durumunu başlatır:
  düğme "Confirm clear?", status "Click Clear again to remove the stored
  password."; 4 saniye içinde ikinci tık parolayı siler, status "Password
  cleared", toast "Password cleared" (success); süre dolunca (tick ile) onay
  geri alınır ve status kayıtlı duruma döner. Kayıtlı yoksa ilk tık işlem
  yapmaz.
- **Kısayol:** plugin oturumu başlarken `hotkey {action: "hotkey-copy",
  enabled: true}` effect'iyle Ctrl+Shift+V'yi kollar. `hotkey-copy` çağrısı
  `copy` davranışıyla aynıdır (kayıtlı yoksa "No password stored" toast'ı).
  Plugin devre dışı bırakılınca/kaldırılınca kollama düşer; eski "switch
  kapalıyken kısayol yoktu / bir sonraki açılışta düşer" davranışı yerine
  kollama anlık yönetilir. Eski `enable_clipboard_password` anahtarı
  etkinleştirme fallback'i olarak Bölüm 5'teki gibi kalır.

#### `plugin:nuget-local`

- **Veri:** `plugin-data/nuget-local/settings.json` (Bölüm 5'teki şema; ilk
  tohumlama eski `nuget_local` alanlarından). İzleme durumu ve aktivite günlüğü
  kalıcı değildir; her oturumda `watching = false` ve boş günlükle başlar
  (bugünkü gibi). `dotnet` CLI çağrıları `hide_console` eşdeğeriyle (Windows'ta
  konsol penceresi yok) çalıştırılır.
- **Ekran:** `header_actions`: `register` ("Register source", secondary),
  `watch` ("Start Watch"/"Stop Watch", primary). Bloklar: `status`
  ("Watching for new builds" / "Watch is idle"), "Watch directory" için
  `inputs` (id `folder`, `text`, placeholder "Path of the folder to watch…",
  mono) ve altında yardım satırı "Enter applies the folder to a running watch.",
  bir `section` içinde Local cache (izlenen klasörün `nugets` alt klasörü) ve
  Global cache (`dotnet nuget locals global-packages --list` sonucu) yolları
  (`metrics`; çözülmemişse "Not resolved yet"), "How it works" `section`
  (üç madde: kaynak kaydı, Watch, her build'de global önbellek temizliği),
  "Activity Log" `section` içinde sayaç rozeti ("<n> refreshed") ve `log`
  (satırlar en yeni önce, en çok 200, boşken "No activity yet — start the
  watch and build something.").
- **Klasör:** input Enter'ı ya da `register`/`watch` aksiyonları güncel metni
  (`inputs.folder`) trim edip kalıcı ayara yazar; izleme sürüyorsa yeni
  klasörle yeniden başlar, sürmüyorsa Local cache yolunu günceller (bugünkü
  `set_nuget_folder` davranışı).
- **İzleyici:** Start Watch güncel klasörü doğrular (boş/var olmayan klasörde
  günlüğe "✗ Watch folder path is invalid or not set in settings." yazılır ve
  izleme başlamaz); geçerliyse "▶ Watching '<klasör>' for new packages..."
  yazar, özyinelemeli tarar (derinlik 10, `*.nupkg` filtresi, 1,5 sn'de bir
  poll), yeni paketler için sırayla: global önbellek girdisi
  `<id-lower>/<version-lower>` varsa siler ("✓ Cleared cache for <id> <version>"
  / "ℹ No cache found..." / "⚠ Could not locate NuGet global packages folder"),
  sayaç penceresini (60 sn) günceller, paketi `<watch>/nugets` altına
  kopyalar (2 sn gecikme, 3 deneme, 500 ms ret; "✓ Copied to <yol>";
  "⚠ Copy skipped: target folder not available"; hata
  "ERROR processing <yol>: <hata>"); Stop "⏹ Stopped watching." yazar.
  Paket adından bilgi çıkarılamazsa "⚠ Could not parse package info from
  <ad>". Register source `dotnet nuget add source <nugets-yolu> --name
  nugets-local` çalıştırır ve mevcut mesajları ("✓ Registered NuGet source...",
  "ℹ ... already registered...", hata/timeout) yazar.
- İzleyici plugin'in kendi worker thread'indedir; host çağrıları
  (`ui`/`invoke`/`tick`) serileşmiş kalır, `shutdown` izlemeyi durdurur.

#### `plugin:snapit`

- **Platform:** yalnız Windows (`platforms: ["windows"]`), `requires:
  ["app:warp-snapit"]`; Linux'ta paket kurulmaz/listelenmez.
- **Veri:** `plugin-data/snapit/settings.json`: `{"schema_version":1,
  "auto_start":false}` (tohumlama `snapit.auto_start`). Layout'lar
  `~/.warp/snapit/layouts/*.json`'dan okunur; dosya biçimi ve bozuk satır
  atlama kuralı korunur (adla sıralı). Layout'lar `init`'te ve her `ui`
  isteğinde yeniden okunur; seçili layout index'i sınırlar içine kıstırılır.
- **Ekran:** `header_actions`: `toggle` ("Start SnapIt"/"Stop SnapIt"),
  `status` ("Running"/"Stopped"), `gallery` (layout seçenekleri: `label` = ad,
  `figure` = layout'un boyutu ve çizgileri dikdörtgen olarak, `selected`),
  `diagram` (seçili layout'un büyük önizlemesi; oran korunur; layout yoksa boş
  kutu), `markdown` (alt açıklama "The engine snaps a dragged window into the
  zones these lines make."), `status`/`markdown` (sürüm satırı: motor
  kuruluysa "SnapIt <version> (<commit>) · <channel> · GPL-3.0", değilse
  "SnapIt · the engine is not installed · GPL-3.0") ve `switches` ("Start
  SnapIt automatically", id `auto-start`; değer pluginde saklanır). Layout
  yoksa açıklama "No layouts yet. SnapIt writes its defaults the first time it
  starts." gösterilir.
- **Motor:** `warp-snapit` yolu `~/.warp/apps.json` app registry'sinden
  (`schema_version: 1`, `apps["warp-snapit"]`, çalıştırılabilir dosya
  doğrulaması) çözülür. Start `warp-snapit.exe --parent <station pid>` olarak,
  konsol penceresi gizlenerek başlatılır; plugin `Child`'ı tutar ve
  `is_running` durumunu canlı yoklar; Stop child'ı sonlandırır; plugin
  `shutdown`'ında da child durdurulur. Start/Stop hataları eski mesajlarıyla
  toast gösterilir ("warp-snapit is not registered; run the suite installer or
  `warp-installer register`", "could not start SnapIt: ..."). Motor
  `--parent` ile Station çıkınca kendisi de çıkar.
- **Otomatik başlatma:** switch açıksa plugin init'te motoru başlatır (eski
  `main.rs` açılış bloğu kalkar). Switch kapatılmışsa açılışta başlatılmaz;
  plugin devre dışıysa/kurulu değilse auto-start olmaz. Sürüm satırı bir
  `--version` çağrısıyla (kitin `sibling::version` davranışı: ilk satır,
  kısa deadline, child'ın erken durdurulması) üretilir; eşleşen alanlar
  `version`, `commit`, `channel`'dır.

#### `plugin:keep-awake`

- **Platform:** yalnız Windows (`platforms: ["windows"]`).
- **Veri:** `plugin-data/keep-awake/settings.json`: `{"schema_version":1,
  "enabled":false}` (tohumlama `keep_awake.enabled`).
- **Ekran:** `status` ("On"/"Off" + "Holds the system and the display awake"),
  `header_actions` veya gövde `actions` içinde `toggle` ("Let it sleep" /
  "Keep awake"). Durum switch değil düğmedir (eski sayfa gibi).
- **Davranış:** Açmak `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED
  | ES_DISPLAY_REQUIRED)` çağrısını, kapatmak `ES_CONTINUOUS`'u uzun ömürlü
  tutulan bir thread'de uygular; hata return'ü status/toast hata mesajına
  dönüşür ("SetThreadExecutionState failed"). Durum ayar dosyasına yazılır;
  plugin init'te açıksa yeniden uygular (eski `main.rs` açılış bloğu kalkar).
  Plugin devre dışı bırakılınca/kapatılınca uyanıklık bırakılır; Station
  çıkınca OS zaten serbest bırakır. Linux'ta paket yoktur.

### 7. Kaldırılan ve korunan davranışlar

**Kaldırılan:**

- `src/ui/formatters.rs`, `src/ui/clipboard_password.rs`, `src/ui/nuget.rs`,
  `src/ui/windows_tools.rs` ve bunların `MainWindow` alanları
  (`formatters`, `nuget_drawer`, `clipboard_drawer`, `snapit_page`,
  `keep_awake_page`, `Tool` enum'u).
- `warp-station-core::nuget` izleme servisi ve `NetCommand::Nuget*` /
  `UiEvent::Nuget`; `Store::start_nuget/stop_nuget/register_nuget_source/
  set_nuget_folder` ve `Store::nuget` alanı.
- `warp-station-core::keepawake` ve `nuget` modülleri; `snapit` modülünün
  layout okuma/motor başlatma kısmı (davranış ve testler plugin crate'lerine
  taşınır; `snapit` modülü host'ta kalmaz).
- Hotkey'in host'ta okuma/kopyalama yapan eski yolu
  (`stored_password_from_settings`, `copy_password_to_clipboard`): soket/ping
  ve kayıt mekanizması kalır, kopya kararı plugin'e gider.
- Eski Settings satırları: "Enable Clipboard Password", "Start SnapIt
  automatically". `main.rs`'teki SnapIt/Keep Awake açılış blokları.
- Eski Tools probe'larındaki yerleşik entity testleri, yerini plugin/Tools
  probe'larına bırakır (kayıp değil; kapsam taşınır).

**Korunan:**

- Pomodoro'nun her davranışı ve yapısı; süreç plugin'i protokolü ve runtime'ı;
  Installer'ın mevcut komutları/paket kaynakları; `~/.warp/station/plugin-data`
  ve paket yolları; eski ayar dosyalarının bilinmeyen alanları; eski veri
  alanlarının tohumlama sonrası yedeklenmesinden sonra tekrar yazılmaması.
- Tools rail girişi, `tool-page` selector'ı, `tool-formatters` selector'ı,
  `WARP_STATION_TOOLS_OPEN` değerleri ve `WARP_STATION_PAGE=tools`.
- Eski araç metinleri, mesajları, gecikmeleri ve sınırları (100 geçmiş satırı,
  200 günlük satırı, 4 sn onay penceresi, 1,5 sn NuGet poll'u, 2 sn kopyalama
  gecikmesi, 3 deneme, 60 sn sayaç penceresi, 48 karakter orta kısaltma).
- SnapIt motorunun Windows-only olması ve `app:warp-snapit` paketi; Suite apps
  Notes satırı; Clipboard Password dışındaki Suite apps davranışı.

## Commands

Kök dizinden, sabitlenmiş toolchain ile:

```sh
# Warp Station (bu repo kökünden)
cargo build --locked
cargo test --locked
cargo test --manifest-path crates/warp-station-core/Cargo.toml
cargo test --locked --manifest-path plugins/formatters/Cargo.toml
cargo test --locked --manifest-path plugins/clipboard-password/Cargo.toml
cargo test --locked --manifest-path plugins/nuget-local/Cargo.toml
cargo test --locked --manifest-path plugins/snapit/Cargo.toml
cargo test --locked --manifest-path plugins/keep-awake/Cargo.toml
cargo test --locked --test plugin_probe
cargo test --locked --test tools_probe --test pomodoro_probe --test settings_probe
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --manifest-path plugins/formatters/Cargo.toml --all-targets -- -D warnings
# (diğer dört plugin için aynı clippy/fmt komutları)
python3 scripts/version.py check

# Warp Suite (../warp-suite kökünden)
cargo test -p warp-installer
cargo test -p warpui-kit-platform
cargo clippy -p warp-installer --all-targets -- -D warnings
cargo fmt --all --check
cargo build -p warp-installer
python3 scripts/meta/version.py check
warp-installer build --plugin formatters
warp-installer build --plugin clipboard-password
warp-installer build --plugin nuget-local
# Windows'ta ayrıca:
warp-installer build --plugin snapit
warp-installer build --plugin keep-awake
```

Not: her plugin crate'i kendi Cargo paketi/lockfile'ıyla ayrı test edilir ve
`scripts/version.py` tarafından Station'ın sürüm artışından muaf tutulur
(`plugins/` zaten `SKIP_DIRS` içinde). Installer'da `platforms` desteği ve yeni
`[plugins.<id>]` girdileri mevcut komutların sözleşmesini değiştirmez.

## Project Structure

```
plugins/formatters/          → yeni: Base64/case plugin'i (Cargo.toml, Cargo.lock, plugin.json, src/**, testler)
plugins/clipboard-password/  → yeni: pano-parola plugin'i (base64 codec, şifreli ayar, hotkey aksiyonu, pano yazımı)
plugins/nuget-local/         → yeni: NuGet izleyici + ekran (dotnet çağrıları, poll, kopya, önbellek temizliği)
plugins/snapit/              → yeni: Windows SnapIt kontrol plugin'i (layout okuma, motor süreci, sürüm satırı)
plugins/keep-awake/          → yeni: Windows Keep Awake plugin'i (SetThreadExecutionState, durum)
plugins/pomodoro/            → değişmez

crates/warp-station-core/src/plugin/
  manifest.rs                → surface, platforms, genişletilmiş rezerve id'ler
  native/screen.rs           → header_actions, inputs, choices, gallery, diagram, log, rows; toast/hotkey effect'leri
  native/protocol.rs         → NativeActionValue::Text, invoke'larda opsiyonel inputs haritası
  native/session.rs / abi.rs / cache.rs → değişmez (ABI 1)
  packages.rs                → platform-dışı plugin'in activation/launch görünümü
crates/warp-station-core/src/
  clipboard_password.rs      → Base64 kodu kalır (Azure Basic auth için); eski araç UI bağımlılığı gider
  nuget.rs, keepawake.rs, snapit.rs → kaldırılır; izleme motoru, uyanık tutma ve layout/motor yardımcıları ilgili plugin crate'lerine taşınır
  hotkey.rs                  → Ctrl+Shift+V kaydı, UNIX soket ping'i ve tetik olayı; kopya kararı plugin'te
  settings.rs                → legacy Option<T> bölümler, tool plugin varsayılanları/fallback'i
src/
  ui/plugins.rs              → NativePluginPage: header_actions, yeni bloklar, string input eşitlemesi
  ui/window.rs               → Tools kabuğu: etkin tool plugin listesi, seçim, sayfa önbelleği; eski Tool enum/alanları kalkar
  ui/settings.rs             → eski iki satırın kaldırılması; Plugins listesi beş plugin'i kapsar
  store/plugins.rs           → tohumlama, etkinleştirme fallback'i, hotkey kollama yaşam döngüsü, tool surface sorguları
  store/mod.rs, net.rs, main.rs → NuGet service/olayları, eski hotkey kopyası ve açılış bloklarının kaldırılması
tests/
  tools_probe.rs             → Tools kabuğu + tool plugin sayfaları (headless)
  plugin_probe.rs            → native yeni blok/effect/input/hotkey/tool surface akışları
  settings_probe.rs          → kaldırılan satırlar, Plugins listesi, fallback
  fixtures/...               → tool fixture native plugin'leri (input/effect/komut yolları için)

../warp-suite (ayrı repo):
  suite.toml                 → beş [plugins.<id>] girdisi
  tools/warp-installer/src/engine/{plugins,config,build,package,channel,suite}.rs → platforms desteği
  docs/agents/{settings-schema,delivery}.md → yeni plugin'ler, manifest alanları, ayar legacy durumu
```

## Code Style

- **Dil ve biçim:** Rust 2024; `cargo fmt`, clippy temiz; yeni `#[allow]`/stub
  yok. Her plugin kendi Cargo paketi/lockfile'ıdır; Station host'u ayrı
  pakettir; hepsi repodaki sabitlenmiş toolchain ile derlenir.
- **ABI:** Export'lar `warp_plugin_` önekli, C çağrı kuralına uygun,
  `#[unsafe(no_mangle)]`; FFI struct'ları `#[repr(C)]`; panic sınırı
  `catch_unwind` ile hata zarfına döner. Host request/response JSON'unu UI
  thread'inde değil worker'da işler. Yeni C sembolü eklenmez.
- **JSON:** Anahtarlar `snake_case`; bloklar `type` ile ayrılır; bilinmeyen
  blok/alan/effect kapalı biçimde (`deny_unknown_fields`) reddedilir. Hata
  mesajları kullanıcıya gösterilebilir; `PluginError` tipi korunur. Yeni bir
  blok/effect için hem doğrulama hem host çizimi hem `debug_selector` hem
  erişilebilir ad yazılır.
- **Plugin crates:** Saf mantık + JSON + (gerektiğinde) std thread/süreç/FFI.
  gpui, `warp-station` binary'si, `warpui-kit-*` bağımlılığı yoktur; tüm
  kullanıcı verisi `data_dir` altında; testlerde gerçek `~/.warp` yok. Ekran
  verisi üretimi ile OS/yan etki kodu ayrı modüllerde tutulur; `screen.rs`
  yan etkisizdir.
- **UI:** Yeni host kontrolleri mevcut `theme`/`shell`/`kit` token ve
  bileşenlerini kullanır. Sabit renk yok; `debug_selector` adları
  `native-block-<tür>-<n>`, `native-input-<id>`, `tool-<plugin-id>`,
  `tool-page` düzenini izler. Eski metinler İngilizce, spec/dokümanlar Türkçe.
- **Örnek blok (SnapIt ekranından):**

```json
{
  "blocks": [
    { "type": "status", "label": "Running", "tone": "success" },
    {
      "type": "gallery",
      "items": [
        {
          "id": "layout-0",
          "label": "3 Part Horizontal",
          "selected": true,
          "figure": {
            "width": 2752,
            "height": 1104,
            "rects": [{ "x": 917.5, "y": 0, "width": 0, "height": 1104 }]
          }
        }
      ]
    },
    {
      "type": "diagram",
      "width": 2752,
      "height": 1104,
      "rects": [{ "x": 917.5, "y": 0, "width": 0, "height": 1104 }]
    }
  ],
  "header_actions": [{ "id": "toggle", "label": "Stop SnapIt", "kind": "primary" }]
}
```

## Testing Strategy

- **Core birim testleri (`warp-station-core`):**
  - Manifest: `surface` (`rail`/`tools`/geçersiz), `platforms` (yok, tek,
    iki, boş, yinelenen, bilinmeyen), platform-dışı manifestin ayrıştırılması
    ve activation blocker'ı; rezerve id listesi; local Add reddi; mevcut
    manifest kurallarının regresyonu.
  - Ekran şeması: `header_actions`, `inputs` (türler, `rows`/`mask_toggle`
    geçerliliği, aralık), `choices` (seçim sayısı), `gallery`/`diagram`
    (geometri sınırları, 64 rect), `log`, `rows` (id/ad alanı); bilinmeyen
    alan/tür, yinelenen id, `section` derinliği; effect'ler (`toast` kind,
    `hotkey` action), bilinmeyen effect; `NativeActionValue::Text` ve `invoke`
    `inputs` haritası (yalnız ekranda inputs varken gönderilmesi, eski
    plugin'lere gitmemesi).
  - Etkinleştirme: `plugins.enabled` önceliği; eski bölümler dosyada varsa
    fallback; temiz dosyada varsayılan etkin; legacy `Option<T>` bölümlerinin
    temiz dosyaya yazılmaması ve bilinmeyen alanların korunması; tohumlama
    (eksik dosya, tek seferlik, başarısızlıkta eski verinin korunması, veri
    alanlarının temizlenmesi ve etkinleştirme bool'larının kalması).
  - Hotkey kayıt/kollama birimleri: kollama/çözme, ikinci plugin'in reddi,
    oturum bitişinde otomatik çözme; mevcut Hyprland komut satırı ve socket
    ping biçimi değişmez.
- **Plugin crate testleri:**
  - `formatters`: Base64 bilinen vektörleri (alphabet/padding/boş/UTF-8 dışı),
    geçersiz karakter hata satırı, UTF-8 kaybı; snake/Pascal dönüşüm
    tabloları; çok satırlı toplu çıktı/sıra; boş/boşluk girdisi; geçmiş kırpma
    (100), kopyalama aksiyonları, mod geçişinde veri korunması; ekran blokları
    ve etkileşim id'leri; ABI zarfı/panic sınırı.
  - `clipboard-password`: şifreleme/çözme; dosya şeması ve bozuk dosya; save
    boş/geçerli, trim; clear iki adım + 4 sn expiry (tick ile); copy/kayıtlı
    yok; hotkey aksiyonu; durum metinleri; pano yazımı test edilebilir bir
    katman arkasında (gerçek pano yok).
  - `nuget-local`: ayar dosyası/tohumlama; klasör filtresi ve özyinelemeli
    tarama (geçici dizin); paket bilgisi ayrıştırma ve filtre eşleşmesi;
    kopyalama gecikmesi/ret; global önbellek temizleme kararı (sahte dizin);
    sayaç penceresi; günlük kırpma (200) ve mesaj biçimleri; izleme
    start/stop/shutdown; `dotnet` çağrıları mock'lu komut katmanı.
  - `snapit`: layout JSON ayrıştırma (geçerli, bozuk satır atlanır, sıralama,
    dosya adı filtresi); ekran (seçim, preview geometrisi, boş layout metni,
    sürüm satırı biçimi); auto-start ayarı; motor start/stop çocuk süreç
    katmanı (test için sahte executable) ve hata mesajları; Platform dışı
    derlemede Windows kodu cfg ile dışarıda.
  - `keep-awake`: ayar yükleme/yazma, init/copy davranışı, hata mesajı, ekran
    durumu; Windows çağrısı test için ince bir sarmalayıcı arkasında.
- **Station probe'ları (headless, scratch HOME paket fixture'larıyla):**
  - Tools kabuğu: etkin tool plugin'lerinin eski sırayla listelenmesi; etkin
    olmayanın görünmemesi; seçim ve fallback; son araç kapanınca boş durum;
    `tool-page`/`tool-<id>` selector'ları; `WARP_STATION_TOOLS_OPEN` eşlemesi.
  - Native sayfa ekleri: `header_actions`, `inputs` (yazma, Enter/Shift+Enter,
    blur revert, busy disable, tick ezmeme, sonuçta temizleme), `choices`,
    `gallery`/`diagram` (tıklama, ölçek), `log`, `rows` (satır + düğme);
    `invoke` `inputs` haritasıyla güncel metnin plugin'e ulaşması.
  - Effect/kısayol: `toast` görünürlüğü; `hotkey` kollama, tetikte aksiyonun
    çağrılması, plugin devre dışıyken kollamanın düşmesi; `notify`/`alert`
    regresyonu yok.
  - Gerçek tool davranışları fixture ya da gerçek crate ile: Formatters akışı
    (mod, geçmiş, kopyala), Clipboard Password (maskeli giriş, kaydet, iki
    adımlı clear, kopyala), NuGet (sahte klasörle izleme günlüğü — gerçek
    `dotnet` gerekmeden), SnapIt (sahte layoutlarla önizleme; Linux'ta paket
    yok), Keep Awake yalnız Windows probe.
  - Yaşam döngüsü: paket güncelleme/devre dışı/kaldırmada tool oturumunun
    kapanması, verinin ve `plugins.enabled` tercihinin korunması; tohumlamanın
    bir kez çalışması; eski ayar satırlarının arayüzde olmaması.
  - Pomodoro/süreç plugin'i/rail/settings regresyon probe'ları değişmeden
    geçer; kaldırılan eski entity testlerinin kapsamı eşdeğer yeni probe'lara
    taşınır (test sayısı azalmaz).
- **Installer testleri (`../warp-suite`):** `platforms` manifest alanı
  doğrulaması; platform-dışı plugin'in build/publish/list'te atlanması ve
  açık `build --plugin` hatası; beş entry'nin app kaynağından derlenmesi
  (fixture native crate ile CI'da); payload içeriği; fingerprint/platform
  değişimi; kanal publish + suite bundle + `packages on/off` + dependency
  (`plugin:snapit` → `app:warp-snapit`) akışı; süreç/Pomodoro regresyonu.
- **Doküman/örnek:** `docs/plugins.md` yeni blok/effect/manifest alanlarını ve
  tool plugin'lerini anlatır; README, Settings şeması (legacy durum) ve
  Installer README/delivery güncellenir; örnek bloklar gerçek çıktıdan kopyalanır.
- **Kalite hedefleri:** fmt, clippy `-D warnings`, tüm testler, design-token
  probe'ları (`theme_probe`, `family_shapes_probe`, `palette_probe`), version
  check; test sayısı azalmaz, atlanan test yok; yeni `#[allow]`/stub yok.

## Boundaries

- **Always:**
  - Her değişiklikten sonra ilgili fmt/lint/test/design-token/version
    komutlarını çalıştır; `CONSTRAINTS.md` çizgisini zayıflatma.
  - Plugin verisini yalnız `plugin-data/<id>/` altında tut; Station ayarlarında
    bilinmeyen alanları ve eski legacy bölümleri koru; tohumlamayı tek seferlik
    ve atomik yap, başarısızlıkta eski veriyi silme.
  - Yeni ekran bloklarını ve effect'leri kapalı sözlük + tam doğrulamayla
    uygula; etkileşim id'lerini ortak ad alanında denetle; busy/editing/tick
    kurallarını koru; tüm etkileşimlerde erişilebilir ad ve selector ver.
  - Yeni blok/effect'lerin host çizimini mevcut kit/tema token'larıyla yap;
    eski metinleri ve davranış sabitlerini koru; kullanıcı verisini, eski
    ayarları ve plugin tercihini silme.
  - Plugin crate'lerini gpui/kit/host binary bağımsız, kendi lockfile'ıyla
    tut; testlerde gerçek `~/.warp`/ağ/pano kullanma.
  - Pomodoro, süreç plugin'leri, Installer'ın mevcut kurulum/paket yolları ve
    Suite apps Notes davranışını regresyona uğratma.
- **Ask first:**
  - Yeni crate/dependency eklemek veya mevcut bağımlılığı yükseltmek.
  - Manifest şemasına bu spec'teki `surface`/`platforms` dışında alan veya
    native blok/effect dışında tür eklemek; ABI sürümünü değiştirmek.
  - Eski ayar bölümlerini tohumlama dışında silmek/başka biçime taşımak;
    `app:warp-snapit` paketini kaldırmak veya SnapIt motoru sözleşmesini
    değiştirmek.
  - Tools'un rail/yerleşim davranışını değiştirmek; tool plugin'lerine rail
    girişi veya ayrı pencere vermek; üçüncü tarafın tool surface kullanımını
    kısıtlamak.
  - Test silmek/atlamak, CI/yapı yapılandırmasını değiştirmek, yeni exception
    eklemek.
- **Never:**
  - Plugin kodunu veya OS çağrılarını gpui/UI thread'ine taşımak; plugin
    panic'inin host'a geçmesine izin vermek; etkileşimli id'leri
    doğrulamadan çizmek.
  - Eski parolayı düz metin olarak yazmak/loglamak; plugin verisini devre dışı
    bırakma/kaldırmada silmek; kullanıcının eski ayar verisini tohumlamadan
    önce silmek.
  - Tool plugin'lerini kurulumda zorla başlatmak/etkinleştirmek (paket kurulu
    değilse yok say); plugin etkin değilken kısayolu, motoru veya uyanık
    durumu başka plugin adına açık bırakmak.
  - SnapIt/Keep Awake'i Linux'ta listelemek veya çalıştırmak; `app:warp-snapit`
    olmadan SnapIt plugin'ini etkinleştirmek.
  - Kullanıcının eski Tools davranışlarından (geçmiş, parola, klasör, layout)
    birini sessizce kaybetmek; başarısız platform işlemini başarı gibi
    göstermek.
  - Sır, token veya kişisel yol commit etmek.

## Success Criteria

- `plugin:formatters`, `plugin:clipboard-password`, `plugin:nuget-local` Linux
  ve Windows'ta; `plugin:snapit` ve `plugin:keep-awake` yalnız Windows'ta
  Installer ile kurulup güncellenebilir; payload'ları yalnız `plugin.json` +
  geçerli platform kütüphanesidir. Linux suite/kanal bu iki paketi içermez;
  `plugin:snapit` `app:warp-snapit` gerektirir.
- Tools bölümü rail'de kalır; etkin tool plugin'lerini eski sırayla listeler,
  seçilenin sayfasını Tools detayında çizer; etkin tool yokken boş durum
  görünür; tool plugin'leri rail'e eklenmez. `tool-formatters` ve `tool-page`
  selector'ları, `WARP_STATION_TOOLS_OPEN` değerleri çalışır. Tool plugin'leri
  etkinleştirilince hemen yüklenir; arka planda tick alır (NuGet izlemesi,
  SnapIt motoru, Keep Awake, kısayol Tools açılmadan da çalışır).
- Taze kurulumda (temiz ayar dosyası) paketleri kurulu ve desteklenen
  platformdaysa beş araç etkindir. `plugins.enabled.<id>` her zaman kazanır.
  Mevcut bir ayar dosyası eski anahtarları taşıyorsa
  `clipboard_password.enable_clipboard_password` / `nuget_local.enable_nuget`
  etkinleştirme fallback'i olur; eski bölümler temiz dosyaya yazılmaz,
  bilinmeyen alanlar korunur.
- İlk etkinleşmede eski veri plugin ayar dosyasına bir kez tohumlanır:
  şifreli parola, NuGet klasörü/filtre/gecikmeler, SnapIt `auto_start`, Keep
  Awake `enabled`; tohumlanan veri alanları Station ayarından temizlenir,
  etkinleştirme bool'ları kalır. Tohumlama başarısızsa eski veri silinmez;
  tekrar açılış kullanıcı verisini ezmez. Eski `~/.warp/pomodoro` benzeri
  hiçbir kullanıcı verisi kaybolmaz.
- Settings → Plugins beşini listeler ve aç/kapat çalışır; eski "Enable
  Clipboard Password" ve Suite apps "Start SnapIt automatically" satırları
  yoktur; Suite apps Notes satırı değişmemiştir. SnapIt otomatik başlatma
  SnapIt plugin sayfasındaki switch'ten yönetilir.
- Native ekran sözlüğü `header_actions` ekran alanı ve `inputs`, `choices`,
  `gallery`, `diagram`, `log`, `rows` bloklarını; effect sözlüğü `toast` ve
  `hotkey`'yi doğrular ve çizer. Geçersiz blok/alan/effect/id tüm ekranı
  reddeder; bilinmeyen alanlar kabul edilmez. `invoke` metin değeri ve
  opsiyonel `inputs` haritası plugin'e güncel metni ulaştırır; eski plugin'lere
  bu alanlar gönderilmez. Pomodoro ve süreç plugin'leri değişmeden çalışır.
- Formatters: dört mod, Base64 bilinen vektörleri ve `[Invalid Base64: ...]`
  mesajı, toplu satır mantığı, 100 satırlık geçmiş, orta kısaltma, kopyalama
  toast'ı, başarıda girdi temizleme, hatada girdi/geçmiş korunması; Enter ve
  Run aynı sonucu verir.
- Clipboard Password: parola yalnız Base64 kodlu dosyada; maskeli giriş ve
  göster/gizle; Save/Enter, boş uyarısı, mesajlar; Copy yalnız kayıtlıysa;
  iki adımlı Clear, "Confirm clear?" ve 4 sn otomatik geri alma; Ctrl+Shift+V
  ile ilk açılış ping yolu ve odak dışı kopyalama korunur, plugin kapatılınca
  kollama düşer.
- NuGet: eski izleme davranışı korunur (1,5 sn poll, özyinelemeli tarama,
  `*.nupkg`, global önbellek temizleme, 2 sn gecikmeli 3 denemeli kopya,
  60 sn sayaç penceresi, 200 satırlık günlük, mesajlar); Register source,
  Start/Stop Watch, Enter'ın klasörü uygulaması, yollar ve "How it works"
  görünür; Watch sayfası kapalıyken sürer ve plugin kapanınca durur.
- SnapIt (Windows): layout'lar önizlenir, seçim oranı korunur, motor
  `--parent` ile başlatılıp durdurulur, sürüm satırı ve hata mesajları
  korunur, auto-start switch'i çalışır; Linux'ta paket/araç görünmez.
- Keep Awake (Windows): aç/kapa, durum kalıcılığı ve açılışta geri yükleme
  çalışır; devre dışı bırakınca uyanıklık bırakılır; Linux'ta paket/araç
  görünmez.
- Eski yerleşik araç dosyaları/kod yolları, `Tool` enum'u, NuGet net servisi,
  eski hotkey kopya kodu ve Settings satırları kalmamıştır; kaldırılan
  testlerin kapsamı yeni probe'larla yer değiştirmiştir.
- Tüm komutlar (Station, beş plugin crate'i, core, Installer, design-token,
  version) yeşildir; test sayısı azalmamış, atlanan test ve yeni bastırma
  yoktur. README, `docs/plugins.md`, suite ayar şeması, Installer
  README/delivery dokümanları yeni tool plugin'lerini, blok/effect'leri,
  manifest alanlarını ve legacy ayar davranışını doğru anlatır.

## Out of Scope (Deferred)

- Notes, Agent, Flow, Scribe veya başka Warp uygulamalarının plugin'e
  taşınması; Station dışında başka bir host'un native sözleşmeyi uygulaması.
- Üçüncü taraf native plugin'ler, sandbox/izin listesi/imzalama, Add plugin'in
  native manifest kabul etmesi; uzak plugin kataloğu/marketplace/otomatik
  güncelleme.
- Tool plugin'leri için rail girişi, ayrı pencere, `window: true` veya mini
  kart; Tools'ta kurulum/silme/güncelleme arayüzü.
- Araçlara yeni özellik eklemek (ör. Formatters'a yeni format, NuGet'e yeni
  paket işlemleri, SnapIt'a yeni snapping davranışı, Clipboard Password'e
  birden çok parola); yalnız davranışlar korunur.
- Native ABI 2 veya yeni C sembolleri; süreç plugin protokolüne yeni blok,
  format değişikliği veya plugin'e kendi penceresini açma yetkisi.
- Kısayolun kullanıcı tarafından yeniden atanabilir olması; Ctrl+Shift+V
  dışında global kısayol.
- Eski `~/.warp/pomodoro` benzeri arşivleri taşıma/silme; bu deltanın beş
  plugin'inin eski verileri dışında herhangi bir kullanıcı dosyasını taşıma.
- Windows dışı platformlarda SnapIt/Keep Awake desteği.

## Open Questions

- Yok. Onayla birlikte Bölüm 1'deki rafinasyon kabul edildi: pano yazımı,
  Keep Awake ve SnapIt motor kontrolü host effect'leri yerine plugin kodunda
  kalır; host yalnız `toast` ve `hotkey` effect'lerini uygular.
