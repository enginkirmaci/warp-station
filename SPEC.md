# Spec: Station Plugin Desteği — V1

Durum: onaylandı (2026-12-26); Tools plugin taşıması ile kısmen değiştirildi (2026-12-27)
Tarih: 2026-12-26
Capability map: [spec/capability-map.md](spec/capability-map.md)
Modüller: `plugin-runtime`, `plugin-ui`, `plugin-settings`, `pomodoro-plugin`

> **Superseded in part:** Pomodoro'nun ayrı uygulama/app-backed adapter yerine
> Station sürecine yüklenen native plugin'e taşınması ve native plugin runtime +
> deklaratif ekran sözleşmesi [SPEC-pomodoro-native-plugin.md](SPEC-pomodoro-native-plugin.md)
> delta'sı ile yürürlüğe girer. Bu spec'in Pomodoro ve plugin runtime'a ilişkin
> ilgili maddeleri o delta ile değiştirilmiştir; süreç plugin'i sözleşmesi ve
> diğer yüzeyler bu spec'teki gibi kalır.
>
> **Superseded in part (Tools):** [SPEC-tools-plugins.md](SPEC-tools-plugins.md)
> delta'sı Tools bölümündeki beş aracı (Formatters, Clipboard Password, NuGet
> Package Manager, SnapIt, Keep Awake) `surface: "tools"` native kütüphane
> plugin'lerine taşır. Bu spec'teki "SnapIt Tools sayfasında kalır", Suite apps
> SnapIt satırının kalması ve manifestin `surface`/`platforms` alanlarıyla ilgili
> ilgili maddeler o delta ile değiştirilmiştir; süreç plugin'i sözleşmesi, rail
> ve Notes yüzeyleri bu spec'teki gibi kalır.

## Objective

Warp Station bugün Repos, Summary, Pomodoro, Tools, About ve Settings bölümlerini
sabit olarak taşır; kullanıcının kendi araçlarını sol rail'e eklemesinin bir yolu
yoktur. Bu V1, Station'a plugin desteği getirir:

- Kullanıcı, `plugin.json` manifesti ve bir çalıştırılabilir dosya içeren yerel bir
  plugin klasörünü Ayarlar'dan ekler; Station paketi kendi yönettiği klasöre
  kopyalar.
- Etkin pluginler en soldaki rail'de görünür. Seçilince Station'ın içerik alanında
  plugin'in tanımladığı deklaratif arayüz çizilir; plugin destekliyorsa kendi
  penceresi de açılabilir.
- Her plugin'ten tek instance çalışır; plugin kodu Station sürecine yüklenmez,
  ayrı bir OS süreci olarak yaşam döngüsünü Station yönetir.
- Birinci taraf pluginler Station ile gelir. V1'in ilk birinci taraf plugin'i
  Pomodoro'dur ve bugünkü zengin sayfasını, pasif davranışını ve verisini korur.
- SnapIt bu spec'in ilk halinde Tools sayfasında kalıyordu; Tools plugin
  delta'sı ile native `plugin:snapit`'e taşındı (bkz. SPEC-tools-plugins.md).
  Notes ve diğer mevcut yüzeyler değişmez.

**Hedef kullanıcılar:** Station'ı kullanan geliştiriciler (ek araçlarını tek
pencerede görmek isteyenler) ve yerel plugin yazarları. Bir plugin yazarı herhangi
bir dilde bir çalıştırılabilir dosya ve manifest yazar; Station'ın izin verdiği
host bileşenlerini kullanarak arayüz tanımlar.

**V1'in başarısı:** kullanıcı bir yerel klasörü ekleyip kapatabildiğinde plugin
rail'de görünür, gömülü sayfası canlı veriyle çizilir, kendi penceresini açabilir,
tek instance kalır; Pomodoro eski kullanıcı tercihi ve davranışı kaybolmadan plugin
yönetimine geçer; tüm kalite kapıları yeşil kalır.

### V1 plugin sözleşmesi

#### Paket ve manifest

Plugin paketi, kökünde `plugin.json` bulunan bir klasördür. Paket kendi kendine
yeterlidir: manifest ve çalıştırılabilir dosya (ve varsa varlıkları) bu klasördedir.

```json
{
  "schema_version": 1,
  "id": "example",
  "name": "Example",
  "description": "What this plugin does",
  "version": "1.0.0",
  "executable": {
    "linux": "bin/example",
    "windows": "bin/example.exe"
  },
  "window": true
}
```

| Alan | Zorunlu | Kural |
| --- | --- | --- |
| `schema_version` | Evet | Yalnızca `1` desteklenir; yeni bir sürüm açık bir hatayla reddedilir. |
| `id` | Evet | Küçük harf ASCII slug: `[a-z0-9]+(?:-[a-z0-9]+)*`, en fazla 40 karakter. `pomodoro` ayrılmıştır; kurulu bir id ile çakışamaz. |
| `name` | Evet | Kırpılmış, boş olmayan görünen ad. Rail ve sayfa başlığı bunu kullanır. |
| `description` | Hayır | Varsayılan boş; sayfa başlığında gösterilir. |
| `version` | Evet | Boş olmayan sürüm metni; görüntülenir, güncelleme anlamı taşımaz. |
| `executable` | Evet | `linux` / `windows` anahtarlı nesne. Geçerli platformun anahtarı zorunludur; değer paket köküne göre göreli bir dosya yoludur. Mutlak yol, `..` veya paket dışına çıkan çözüm reddedilir. Dosya var olmalıdır; Unix'te çalıştırma izni de aranır. |
| `window` | Hayır | Varsayılan `false`. `true` ise arayüzde “Open window” eylemi görünür ve plugin'in `open_window` metodunu çağrılabilir. |

Bilinmeyen üst düzey manifest alanları yok sayılır (ileri uyumluluk). Arayüz
manifestte tanımlanmaz; plugin onu çalışma zamanında süreç protokolüyle tanımlar.
Manifest yalnızca kimlik, metadata, çalıştırılabilir dosya ve pencere yeteneğini
taşır.

#### Yollar, kurulum ve kayıt

- **Kurulu paket kopyası:** `~/.warp/station/plugins/<id>/`.
- **Plugin verisi:** `~/.warp/station/plugin-data/<id>/`; Station süreç başlamadan
  önce oluşturur ve plugin'e ortam değişkeniyle verir. Plugin ayarları/verisi
  plugin'e aittir.
- **Pomodoro:** kendi verisi `~/.warp/pomodoro` altında kalır; taşınmaz.

**Ekleme akışı:** Ayarlar → Plugins'te kullanıcı bir klasör seçer (yazar veya
Browse… ile) ve ekler. Station manifesti doğrular; geçerliyse paketi önce geçici bir
hedefe kopyalar, sonra `~/.warp/station/plugins/<id>/` konumuna taşır. Yeni plugin
`installed` listesine eklenir ve etkin yapılır; henüz süreci başlatılmaz. Kaynak
klasöre hiçbir zaman yazılmaz. Doğrulama veya kopyalama başarısızsa hiçbir kısmi
kurulum ve ayar değişikliği kalmaz; hata Ayarlar'da açık mesajla gösterilir.
Aynı id ile ikinci ekleme ve birinci taraf id'siyle çakışma reddedilir. V1'de yerinde
güncelleme yoktur; güncellemek için kaldırıp yeniden eklenir.

**Kaldırma:** yalnızca yerel üçüncü taraf pluginler kaldırılabilir. Station süreci
durdurur, kaydı ve rail girişini kaldırır, kendi paket kopyasını siler. Kullanıcının
kaynak klasörü ve plugin verisi (`plugin-data/<id>/`) korunur. Birinci taraf
pluginler kaldırılamaz; yalnızca kapatılabilir.

**Ayarlar:** `AppSettings`'e yeni bir `plugins` bölümü eklenir:

```json
{
  "schema_version": 1,
  "plugins": {
    "installed": ["example"],
    "enabled": {
      "pomodoro": true,
      "example": true
    }
  }
}
```

- `installed`: kurulu yerel üçüncü taraf plugin id'leri; ekleme sırasını korur ve
  rail'deki sıralamayı belirler.
- `enabled`: plugin id → etkinlik. Yerel plugin yalnızca açıkça `true` ise etkindir.
  Birinci taraf Pomodoro için bu haritada kayıt yoksa eski
  `pomodoro.enable_pomodoro` değeri (yoksa `true`) kullanılır; böylece eski
  kullanıcının “kapalı” tercihi korunur. Pomodoro etkinleştirildiğinde
  yeni haritaya açık değer yazılır. Eski alan geriye dönük uyumluluk için silinmez,
  Ayarlar UI'ında artık gösterilmez.
- Bölüm bilinmeyen anahtarları koruyacak şekilde mevcut ayar servisiyle yazılır.
  Kurulu bir id'nin paketi eksik/bozuksa diğer pluginler çalışmaya devam eder; o
  plugin Ayarlar'da hata satırı olarak görünür, rail'e eklenmez ve kaldırılabilir.

#### Süreç yaşam döngüsü

- Plugin kodu Station sürecine yüklenmez. Her etkin yerel plugin için Station en
  fazla bir OS süreci çalıştırır (plugin id başına tek instance).
- Ekleme, etkinleştirme veya Station açılışı süreci başlatmaz. Üçüncü taraf plugin
  ilk kez rail'den seçildiğinde başlar; sonraki seçimler ve işlemler aynı süreci
  kullanır. Süreç çalışırken rail'den başka bölüme geçmek onu durdurmaz; sayfa
  görünmezken istek/poll yapılmaz.
- Üçüncü taraf plugin süreci arka planda başlar; kendi penceresini kendiliğinden
  açmaz. Pencere yalnızca manifest `window: true` ise görünen “Open window”
  eylemiyle `open_window` çağrılarak açılır.
- Devre dışı bırakma veya kaldırma, Station'ın yönettiği süreci durdurur; süreç
  çalışmıyorsa tekrar başlatılmaz. Etkinleştirme süreci hemen başlatmaz; plugin
  tekrar seçilene kadar bekler. Station kapanırken Station'ın yönettiği tüm
  plugin süreçleri durdurulur; arkada yetim süreç kalmaz.
- Süreç beklenmedik biçimde kapanırsa otomatik yeniden başlatma döngüsü yoktur;
  sayfa hatayı ve “Retry” seçeneğini gösterir. Sonraki seçim/retry yeni ve tek bir
  süreç başlatır.
- **Pomodoro istisnası:** Pomodoro'yu rail'den seçmek `warp-pomodoro` sürecini
  başlatmaz; bugünkü gibi sayfa yalnızca durumu okur. Kullanıcı Start veya Open
  dediğinde mevcut yol çalışır. Pomodoro plugin'ini kapatmak rail girişini gizler
  ve polling'i durdurur; çalışan bir `warp-pomodoro` uygulamasını öldürmez.
  `warp-pomodoro` kendi verisini ve kapısını aynen korur.
- Plugin süreçleri: çalışma dizini kurulu paket klasörü; ortam değişkenleri
  `WARP_STATION_PLUGIN_ID`, `WARP_STATION_PLUGIN_DIR`,
  `WARP_STATION_PLUGIN_DATA_DIR`; Windows'ta konsol penceresi gizlenir. Station
  kapatma/durdurma sırasında stdin'i kapatır; plugin stdin EOF'ta çıkmalıdır,
  çıkmazsa Station kısa bir bekleme sonrası süreci sonlandırır.

#### Süreç protokolü

Protokol, sürecin stdin/stdout'u üzerinden satır başına bir UTF-8 JSON nesnesidir
(NDJSON). stdout yalnızca protokole ayrılmıştır; loglar stderr'e gider.

**Station → plugin isteği:**

```json
{"id": 1, "method": "ui", "params": {}}
```

**Plugin yanıtı (başarı):**

```json
{"id": 1, "ok": true, "result": {"blocks": []}}
```

**Plugin yanıtı (hata):**

```json
{"id": 1, "ok": false, "error": "human-readable message"}
```

V1 metotları:

| Metot | Params | Sonuç |
| --- | --- | --- |
| `ui` | `{}` | `{"blocks": [...]}` — güncel deklaratif görünüm. |
| `invoke` | `{"action": "<id>"}` | `{"blocks": [...]}` — eylem sonrası güncel görünüm. |
| `open_window` | `{}` | `{}` — plugin kendi penceresini gösterir/öne getirir. Yalnızca manifestte `window: true` ise çağrılır. |

- Her plugin için aynı anda en fazla bir istek uçlar; Station eylemleri ve poll'ları
  sıraya alır. Yanıtın `id`'si istekle eşleşmelidir.
- Bozuk JSON, eşleşmeyen id, bilinmeyen metot, hata yanıtı, süreç çıkışı veya
  sınırlı süre içinde yanıt gelmemesi sessizce yutulmaz; sayfa/Ayarlar kullanıcıya
  açık hata gösterir ve UI bloklanmaz. Tüm süreç G/Ç'si UI thread'i dışında yapılır.
- Görünüm yanıtındaki bloklar aşağıdaki şemaya göre doğrulanır. Bilinmeyen blok
  türü veya eksik zorunlu alan yanıtın tamamını geçersiz kılar; Station o plugin
  için hata durumu gösterir, kısmi/rastgele UI çizmez.

#### Deklaratif arayüz (V1 host bileşenleri)

Plugin yalnızca veri ve izin verilen blokları tanımlar; widget'ı, temayı,
erişilebilirliği ve yerleşimi Station çizer. V1'de dört blok vardır:

| Blok | Alanlar | Station davranışı |
| --- | --- | --- |
| `markdown` | `text` (zorunlu string) | Mevcut Markdown renderer'ıyla çizilir; ham HTML/script çalıştırılmaz. |
| `list` | `items`: dizi; her öğede `title` (zorunlu), `subtitle`, `badge` (opsiyonel string), `tone` (opsiyonel renk tonu), `action` (opsiyonel eylem id'si) | Station'ın sakin list-row düzeniyle çizilir. `action` varsa satıra tıklamak `invoke` çağırır. |
| `status` | `label` (zorunlu string), `tone` (opsiyonel) | Kompakt durum etiketi olarak çizilir. |
| `actions` | `items`: dizi; her öğede `id` (zorunlu, boş olamaz), `label` (zorunlu), `kind` (`primary`/`secondary`, varsayılan `secondary`), `disabled` (opsiyonel bool) | Erişilebilir düğmeler; tıklama `invoke` çağırır, yanıtın görünümü uygulanır. |

- `tone`: `neutral`, `accent`, `warning`, `danger`, `success`; varsayılan
  `neutral`. Yeni bir ton/renk plugin tarafından icat edilemez.
- Sayfa başlığı manifestteki `name` ve `description`'ı gösterir. Manifestte
  `window: true` ise başlıkta “Open window” eylemi bulunur; Pomodoro'da bu rol
  mevcut “Open Pomodoro” düğmesidir.
- Sayfa, plugin bölümü seçiliyken ve pencere etkin/görünürken saniyede bir `ui`
  ile tazelenir (Pomodoro'nun mevcut polling ritmi); görünmezken veya odak
  yokken poll durur. Seçime girişte ve her eylemden sonra hemen istek atılır.
- Yükleme, boş görünüm ve hata durumları ayrı ayrı çizilir; hata mesajı ve Retry
  sunulur. Desteklenmeyen blok/alan ya da plugin hatası Station'ı çökertmez.
- V1'de plugin özel ikon, resim, form alanı, grafik veya serbest yerleşim
  getiremez. Üçüncü taraf rail girdileri standart plugin ikonunu kullanır;
  Pomodoro mevcut timer ikonunu korur.

### Modül spec'leri (build sırasına göre)

#### `plugin-runtime` — 1. modül

**Amaç:** gpui'siz, test edilebilir plugin platformu: manifest/UI veri sözleşmesi,
yerel paket kurulumu ve kaydı, ayarlar bölümü, tek-instance süreç yaşam döngüsü,
deklaratif görünüm doğrulaması ve birinci taraf katalog altyapısı.

**Teslimatlar:**

- `plugin.json` manifest tipleri, id doğrulaması, ayrılmış id kontrolü, platform
  çalıştırılabilir dosyası çözümü ve göreli yol güvenliği.
- `PluginBlock` / `PluginView` modeli, JSON ayrıştırma ve doğrulama; bilinmeyen blok
  türlerini kapalı biçimde reddetme.
- `AppSettings.plugins` bölümü (`installed`, `enabled`), varsayılanlar, eski
  Pomodoro tercihi için birinci taraf başlangıç kancası.
- Kurulum servisi: doğrula → geçici klasöre kopyala → `plugins/<id>/` altına taşı →
  kaydı yaz; hata halinde hiçbir kısmi durum bırakma. Kaldırma, devre dışı bırakma,
  etkinleştirme, veri klasörü oluşturma.
- Süreç oturumu: NDJSON istek/yanıt, arka planda başlatma, id başına tek süreç,
  istek serileştirme, sınırlı süre, temiz durdurma (stdin kapatma + gerekirse
  terminate), hata tipleri; stdout yalnızca protokol, stderr log.
- Birinci taraf plugin kayıt kancası: id, ad, açıklama, ikon, varsayılan etkinlik ve
  eski ayar geri dönüşü; runtime Pomodoro UI'ı bilmez.

**Bağımlılık:** yok.

**Kabul kriterleri:**

- Geçerli test paketi eklenince klasör `~/.warp/station/plugins/<id>/` altına
  kopyalanır, `installed` ve `enabled` doğru yazılır, kaynak klasör değişmez; süreç
  başlamaz.
- Eksik/bozuk manifest, desteklenmeyen `schema_version`, ayrılmış/çakışan id,
  geçersiz platform yolu, eksik çalıştırılabilir dosya ve kopyalama hatası açık
  hatayla reddedilir; geride dosya veya ayar değişikliği kalmaz.
- Kaldırma Station kopyasını siler; kaynak klasör ve `plugin-data/<id>/` kalır.
- Bir fixture plugin süreci yalnızca ilk seçimde bir kez başlar; ardışık seçimler
  aynı süreci kullanır; disable/remove/Station çıkışında durdurulur; olmayan bir
  süreç başlatılmaz. Hata/çıkış/timeout açık hataya dönüşür.
- Tüm blok türleri doğrulanır; bilinmeyen blok/alan veya hatalı yanıt panik
  üretmeden reddedilir. Core crate gpui'ye bağımlı olmaz; testleri görüntüsüz
  çalışır.

#### `plugin-ui` — 2. modül

**Amaç:** Plugin'lerin sol rail'deki girişleri ile gömülü canlı sayfalarını
Station'ın mevcut görsel dili ve host bileşenleriyle çizmek; plugin süreçleriyle
yaşam döngüsünü UI'a bağlamak.

**Teslimatlar:**

- Rail: etkin pluginler Summary ile Tools arasında; önce birinci taraf Pomodoro
  (mevcut konumu), ardından kurulu üçüncü taraf pluginler `installed` sırasıyla.
  Pomodoro timer ikonunu, üçüncü taraf pluginler standart plugin ikonunu kullanır;
  etiket tek satırdır. Seçili plugin rail'de seçili görünür.
- Dinamik bölüm yönlendirmesi: `Section` yalnızca sabit bölümlerle sınırlı kalmaz;
  plugin id'siyle açılan sayfa seçili plugin'i bilir. Etkin olmayan/kaldırılmış
  plugin seçiliyse Repos'a düşülür; rail'den giriş kalkar.
- Genel `PluginPage`: başlık + blokları sırayla çizen host renderer'ı; Markdown,
  list, status, actions bileşenleri; `open window` düğmesi; loading/empty/error/
  retry durumları; işlem sırasında ilgili düğmelerin busy/disabled olması.
- İlk seçimde üçüncü taraf sürecini başlatma ve sayfayı yükleme; seçim/eylem
  isteklerini arka planda yürütme; görünürken saniyelik tazeleme, gizliyken durma.
- Birinci taraf özel sayfa kancası: belirli bir plugin id'si için Station'ın
  yerleşik sayfa entity'sini kullanma imkânı (Pomodoro bunu kullanır); genel
  renderer yalnızca üçüncü taraf paketleri içindir.
- Mevcut `PomodoroPage`'in rail/poll aktivasyon yöntemiyle uyumu; mevcut Pomodoro
  selector'ları ve `WARP_STATION_PAGE=pomodoro` davranışı korunur.
- Erişilebilirlik, `debug_selector`'lar ve tasarım token'ları: yeni renk/tipografi/
  ikon icat edilmez; `theme`, `shell` ve mevcut kit bileşenleri kullanılır.

**Bağımlılık:** `plugin-runtime`.

**Kabul kriterleri:**

- Etkin fixture plugin rail'de doğru yerde görünür; seçilince süreç tam bir kez
  başlar ve sayfa açılır; art arda seçimler ikinci süreç başlatmaz.
- Fixture görünümündeki Markdown/list/status/actions blokları çizilir; action veya
  list satırına tıklamak `invoke` gönderir ve dönen görünümü uygular.
- `window: true` ise “Open window” görünür ve `open_window` çağırır; değilse
  görünmez. Pomodoro'nun mevcut “Open Pomodoro” akışı değişmez.
- Bozuk görünüm/yanıt/çökmüş süreç sayfada açık hata ve Retry gösterir; Station
  UI'ı bloklanmaz. Sayfa gizlenince poll durur, süreç çalışmaya devam eder.
- Plugin devre dışı bırakılınca rail'den kalkar ve aktif sayfa Repos'a düşer.
- Mevcut başlık/sidebar/tools davranışı ve tasarım kapıları bozulmaz.

#### `plugin-settings` — 3. modül

**Amaç:** Plugin yönetimini Ayarlar'ın tek yerinde toplamak: birinci taraf
katalog, kurulu yerel pluginler, ekleme, etkinleştirme/kapatma, kaldırma ve hata
durumları.

**Teslimatlar:**

- Ayarlar'da `Apps and tools` ailesinde yeni **Plugins** bölümü (Suite apps'tan
  sonra, Platforms'tan önce); açıklama: “Add, enable and manage plugins”.
- Bölüm içeriği:
  - Birinci taraf katalog satırları (V1'de Pomodoro) ve etkinlik anahtarı.
  - Kurulu yerel plugin satırları: ad/sürüm/açıklama (manifestten), etkinlik
    anahtarı ve `Remove` eylemi. Bozuk/eksik paketler id + hata mesajıyla
    görünür ve kaldırılabilir.
  - “Add plugin” alanı: yol alanı + Browse… (mevcut `prompt_for_paths` klasör
    seçici deseni) + `Add` düğmesi. Kısa yardım metni `plugin.json` içeren klasör
    seçilmesini söyler.
- Ekleme doğrulama/kopyalama arka planda çalışır; boş yol veya çalışan işlemde
  `Add` devre dışıdır. Başarıda alan temizlenir, satır ve rail girişi hemen
  görünür; başarısızlıkta hata satır içinde açıkça yazar ve hiçbir durum değişmez.
- Etkinlik değişimi anında otomatik kaydedilir; rail ve süreç yaşam döngüsü aynı
  anda güncellenir. Devre dışı bırakma süreci durdurur; etkinleştirme süreci
  başlatmaz.
- `Remove` yalnızca üçüncü taraf pluginlerde bulunur; ek onay penceresi yoktur;
  Station kopyasını siler, kullanıcının kaynağını ve plugin verisini bırakır.
- Bölüm mevcut Ayarlar filtreleme, otomatik kaydetme, boş durum ve erişilebilirlik
  kurallarına uyar; `InputState`, kit switch/button satırları ve tema token'ları
  kullanılır. Yeni güvenlik onayı/uyarı adımı eklenmez.

**Bağımlılık:** `plugin-runtime`.

**Kabul kriterleri:**

- Plugins bölümü Ayarlar'da görünür; test fixture plugin'i yol alanından eklenince
  kopyalanır, satır etkin görünür ve rail'e eklenir; süreç hemen başlamaz.
- Eksik manifest, geçersiz manifest, ayrılmış/çakışan id, eksik çalıştırılabilir
  dosya hataları satır içinde gösterilir; satır/rail/ayarlar değişmez.
- Anahtar kapatma/açma rail'i ve süreci doğru yönetir; `Remove` satırı ve rail
  girişini kaldırır, kopyayı siler, veriyi korur; bozuk kayıtlar hata satırından
  kaldırılabilir.
- Diğer Ayarlar bölümleri ve filtre davranışı bozulmaz; mevcut settings probe'ları
  yeni bölüm/çıkarılan Pomodoro satırı için güncellenir.

#### `pomodoro-plugin` — 4. modül

**Amaç:** Pomodoro'yu ilk birinci taraf plugin olarak bağlamak; mevcut kullanıcı
deneyimini, verisini ve ayar tercihini kaybetmeden plugin yönetimine taşımak.

**Teslimatlar:**

- Birinci taraf kayıt: id `pomodoro`, ad `Pomodoro`, mevcut açıklama/ikon
  (`icons/icon-timer.svg`), varsayılan etkin. Yeni `plugins.enabled` kaydı yoksa
  eski `pomodoro.enable_pomodoro` (yoksa `true`) değeri kullanılır.
- Mevcut `PomodoroPage` özel sayfa kancasıyla açılır: canlı sayaç, faz, cycle,
  günlük/haftalık istatistikler, Start/Pause, Skip, Reset, “Open Pomodoro”,
  `~/.warp/pomodoro` durum dosyası ve kapı protokolü aynen korunur.
- Sabit rail girdisi ve eski `pomodoro_enabled` yönlendirmesi kaldırılır; rail
  girişi plugin katalogundan gelir ve mevcut konumunu (Summary'den sonra,
  Tools'tan önce) korur. Devre dışıysa rail'de yoktur; `WARP_STATION_PAGE=pomodoro`
  etkin değilse Repos'a düşer.
- Ayarlar: Suite apps'tan “Enable Pomodoro” satırı kaldırılır; bölüm açıklaması
  yalnızca Notes'u anar (SnapIt satırı Tools plugin delta'sı ile kaldırılmıştır).
  Pomodoro, Plugins bölümünde birinci taraf
  katalog satırı olarak anahtarıyla görünür ve aynı yeni plugin etkinlik durumunu
  yazar.
- Seçmek `warp-pomodoro`'yu başlatmaz (pasif davranış); Start hâlâ uygulamayı
  `--start` ile açar/komut gönderir, Open penceresini açar. Devre dışı bırakmak
  rail'i gizler, polling'i durdurur ve gerekirse Repos'a düşürür; çalışan
  `warp-pomodoro` sürecini öldürmez.
- `warp-pomodoro` uygulamasında, veri klasöründe, durum dosyasında veya kapı
  protokolünde değişiklik yapılmaz.

**Bağımlılık:** `plugin-runtime`, `plugin-ui`, `plugin-settings`.

**Kabul kriterleri:**

- Yeni kurulumda Pomodoro etkin plugin olarak gelir, rail'de eski konumunda
  görünür ve sayfası bugünkü tüm davranışlarıyla açılır.
- Eski ayarda `pomodoro.enable_pomodoro=false` olan kullanıcıda Pomodoro kapalı
  gelir; rail girişi yoktur, sayfa Repos'a düşer, eski tercih kaybolmaz.
- Plugins bölümündeki anahtar Pomodoro'yu kapatıp açar; rail girişi kalkar/geri
  gelir; kapatma çalışan Pomodoro uygulamasını öldürmez; Start/Open davranışı
  değişmez.
- Suite apps'ta eski Pomodoro satırı yoktur; Notes satırı değişmez. SnapIt
  satırı Tools plugin delta'sı ile kaldırılmıştır (auto-start SnapIt plugin
  sayfasındadır).
- `pomodoro_probe` ve `settings_probe` güncellenmiş haliyle geçer; mevcut
  selector'lar (`rail-pomodoro`, `pomodoro-page` ve sayfa içi kontroller)
  korunur; rail'de ikinci bir Pomodoro girişi oluşmaz.

## Tech Stack

- Rust 1.100 (pinned; edition 2024), rustfmt ve clippy `-D warnings`.
- GPUI 0.3 + gpui-kit 1.0; `warpui-kit-core`, `warpui-kit-platform`,
  `warpui-kit-markdown` (`kits-v0.2.229` ailesi). UI `theme` ve `shell`
  token'larıyla çizilir.
- Uygulama kök paket (`warp-station`, `src/`, `tests/`); başsız mantık
  `crates/warp-station-core/` (gpui bağımlılığı yok).
- Mevcut `serde` / `serde_json` ve standart süreç API'leri yeterlidir; V1 için
  yeni crate/dependency planlanmaz. Yeni bir bağımlılık gerekirse önce sorulur.
- Ayarlar mevcut `SettingsService` / `warpui-kit-platform::config::Store`
  üzerinden versioned `settings.json`'a yazılır. Klasör seçimi için GPUI'nin
  mevcut `prompt_for_paths` klasör seçici deseni kullanılır.
- Platformlar: Linux (Wayland/X11) ve Windows. Pomodoro iki platformda da çalışır;
  SnapIt ve Keep Awake yalnızca Windows'ta (Tools plugin'leri) çalışır.

## Commands

Repo kökünden, pinli toolchain ile (`PATH="$HOME/.cargo/bin:$PATH"` gerekirse):

```sh
# Build
cargo build --locked

# Type check
cargo check --locked --all-targets
cargo check --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets

# Dev
cargo run

# App tests (unit + probes)
cargo test --locked

# Headless service crate tests (separate package)
cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml

# Focused plugin probes
cargo test --locked --test plugin_probe
cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml plugin

# Format
cargo fmt --all --check
cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check

# Lint
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings

# Design-token gates
cargo test --locked --test theme_probe --test family_shapes_probe --test palette_probe -- --test-threads=1

# Version consistency
python3 scripts/version.py check
```

## Project Structure

```
crates/warp-station-core/src/
  plugin/
    mod.rs          → plugin sözleşmesi, hata tipi, genel API / re-export'lar
    manifest.rs     → plugin.json ayrıştırma, id/yol/çalıştırılabilir doğrulama
    ui.rs           → deklaratif PluginView / PluginBlock modeli ve doğrulama
    registry.rs     → kurulu kopyalar, plugins ayarı, ekle/kaldır/aç/kapat, katalog
    process.rs      → NDJSON stdio protokolü, tek-instance süreç yaşam döngüsü
  settings.rs       → AppSettings.plugins ve varsayılan/geri dönüş değerleri
  paths.rs          → plugins ve plugin-data klasörleri (AppPaths üzerinden)
  lib.rs            → `pub mod plugin;`
src/
  store/
    plugins.rs      → Store'un plugin state'i, rail kataloğu, ekle/kaldır/aç/kapat
    mod.rs          → plugin servisinin Store'a bağlanması
  ui/
    plugins.rs      → rail girişleri, PluginPage host renderer'ı, blok bileşenleri
    settings.rs     → Plugins bölümü, ekleme akışı, switch/remove satırları
    window.rs       → dinamik rail yönlendirmesi, plugin sayfaları, Repos fallback
    pomodoro.rs     → mevcut zengin sayfa; Pomodoro plugin'inin özel sayfası
    mod.rs          → `pub mod plugins;`
docs/
  plugins.md        → plugin paketi/manifest/protokol/UI blokları yazar rehberi
spec/
  capability-map.md → onaylı capability map
SPEC.md             → bu spec
README.md           → plugin desteği ve plugin ekleme özeti
tests/
  plugin_probe.rs   → yeni: ekleme, rail, sayfa, eylem, pencere, yaşam döngüsü
  pomodoro_probe.rs → plugin rail'i ve geriye dönük tercih için güncellenir
  settings_probe.rs → Plugins bölümü ve kaldırılan Pomodoro satırı için güncellenir
  common/mod.rs     → scratch HOME ve fixture plugin yardımcıları
```

Notlar:

- Çekirdek crate'teki plugin mantığı gpui içermez; davranışın büyük kısmı
  görüntüsüz birim testleriyle doğrulanır.
- Test fixture plugin'i gerçek bir üçüncü taraf uygulaması değildir; protokolü
  uygulayan küçük, test-özel bir çalıştırılabilir dosyadır. Testler gerçek
  `warp-pomodoro` veya ağ kullanmaz.
- Yeni `plugins` ayar bölümü, suite'in ortak ayar sözleşmesi
  (`warp-suite/docs/agents/settings-schema.md`) içinde de belgelenir.

## Code Style

Örnek (çekirdek plugin UI modeli; gerçek kodda tipler kendi modüllerinden gelir):

```rust
/// One block a plugin may ask Station to draw. The plugin supplies data only;
/// Station owns every widget, color token and accessibility label.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginBlock {
    Markdown { text: String },
    List { items: Vec<PluginListItem> },
    Status {
        label: String,
        #[serde(default)]
        tone: PluginTone,
    },
    Actions { items: Vec<PluginAction> },
}
```

- **Dil ve biçim:** Rust 2024, `cargo fmt`, clippy temiz; yeni `#[allow]`,
  `#[expect]`, `todo!()`, `unimplemented!()` veya sessiz hata yutma yok.
- **İsimlendirme:** Rust tipleri `UpperCamelCase` (`PluginManifest`,
  `PluginSession`, `PluginError`); fonksiyon/alanlar `snake_case`; JSON anahtarları
  `snake_case`; plugin id'leri ve modül id'leri `kebab-case`. Birinci taraf id'si
  `pomodoro`'dur.
- **Katman:** gpui'siz iş mantığı `warp-station-core/src/plugin/` altında; UI
  yalnızca bu API'yi çağırır. Hata mesajları kullanıcıya gösterilebilecek kadar
  açık, tip hatası `PluginError`; `unwrap`/`expect` yalnızca testlerde.
- **Dokümantasyon:** Modül başlarında `//!` ile sözleşme ve invariants (ör.
  “plugin kodu Station sürecine yüklenmez”); yorumlar kısa ve gerekçeli. Kod ve
  UI metinleri İngilizce; spec/kullanıcı dokümanları Türkçe.
- **GPUI:** Mevcut `theme`/`shell` bileşenleri ve `InputState`/button/switch
  kalıpları; sabit renk/ölçü kopyası yok. Her etkileşimli öğede erişilebilir ad ve
  `debug_selector`; yükleme/hata/boş durumlar çizilir; bloklayan iş UI thread'inde
  yapılmaz. Mevcut Pomodoro selector'ları (`rail-pomodoro`, `pomodoro-page`,
  sayfa içi kontroller) korunur.
- **Testler:** Davranışı anlatan `snake_case` adlar; scratch dizinler; gerçek
  kullanıcı dosyalarına dokunmama; sıralama gerektiren çevre değişkeni testleri
  kilitlenir.

## Testing Strategy

**Seviyeler ve yerler:**

- **Çekirdek birim testleri** (`crates/warp-station-core/src/plugin/*`,
  `settings.rs`): manifest ayrıştırma/doğrulama (geçerli, eksik alan, desteklenmeyen
  schema, ayrılmış/çakışan id, güvenli olmayan yol, eksik platform executable),
  `PluginBlock` doğrulama (tüm bloklar + bilinmeyen tür/eksik alan), ayar
  varsayılanları/geri dönüşü, kurulum/kopyalama/geri alma, kaldırma/veri koruma,
  protokol çerçeveleme/istek eşleme/hatalar ve süreç yaşam döngüsü.
- **Uygulama headless probe'ları** (`tests/plugin_probe.rs`): scratch HOME ve
  fixture plugin ile gerçek `MainWindow`/`SettingsPage` çizimi; Settings'ten ekleme,
  rail görünürlüğü/sırası, ilk seçimde tek süreç, gömülü sayfa blokları, action ve
  list tıklaması, `open_window`, poll'ün gizliyken durması, disable/remove
  davranışı, hata durumları, yeni süreç başlamaması ve veri koruma.
- **Mevcut probe güncellemeleri:** `tests/pomodoro_probe.rs` (plugin rail'i,
  etkin/kapalı durum, eski tercih göçü, pasif davranış, Start/Open, fallback) ve
  `tests/settings_probe.rs` (Plugins bölümü, Suite apps'ta Pomodoro satırının
  kalkması, Notes/SnapIt satırlarının kalması). Diğer probe'lar yeşil kalmalı.
- **Tasarım kapıları:** `theme_probe`, `family_shapes_probe`, `palette_probe`
  yeni yüzeylerin paylaşılan token'ları kullandığını doğrular.
- **Fixture plugin:** test-özel, küçük bir çalıştırılabilir dosya; geçerli/bozuk
  görünüm, hata yanıtı, gecikme/timeout, `open_window` çağrısını kaydetme ve
  `invoke` sonrası görünüm değiştirme senaryolarını destekler. Testler gerçek
  plugin veya `warp-pomodoro` başlatmaz; ağ kullanmaz.
- **İzolasyon:** testler `HOME`/`USERPROFILE` ve `XDG_CONFIG_HOME`'u geçici
  dizine çevirir; paylaşılan env için mevcut kilit deseni kullanılır; kullanıcının
  `~/.warp`'ına ve gerçek plugin klasörlerine dokunulmaz.
- **Kalite hedefleri:** tüm app + core testleri geçer; test sayısı azalmaz; yeni
  testler atlanmaz; clippy uyarısız; değişen satırlarda %80 coverage hedefi
  (cargo-llvm-cov kurulana kadar ölçülmez, gate değildir); sıcak tam suite süresi
  mevcut 90 saniye bütçesini korur.

## Boundaries

- **Always:**
  - Paketi kopyalamadan önce manifesti, id'yi, platform çalıştırılabilir dosyasını
    ve yolları doğrula; hata halinde kısmi kurulum/ayar bırakma.
  - Yalnızca Station'ın yönettiği kopyayı çalıştır; kullanıcının kaynak klasörüne
    yazma/silme; devre dışı bırakma ve kaldırmada plugin verisini silme.
  - Plugin kodunu ayrı OS sürecinde tut; tüm süreç G/Ç'sini UI thread'i dışında,
    sınırlı süreyle ve tek instance kuralla yap; hata/timeout'u kullanıcıya göster.
  - Deklaratif görünümü yalnızca izin verilen host bloklarıyla çiz; geçersiz
    blok/yanıtı reddet; sabit tema token'larını ve mevcut shell/kit bileşenlerini
    kullan.
  - `warp-station-core`'u gpui'siz tut; ayarları mevcut ayar servisiyle, bilinmeyen
    anahtarları koruyarak yaz; Pomodoro/SnapIt davranışını ve verisini koru.
  - Her değişiklikten sonra ilgili format, lint, test, design-token ve version
    komutlarını çalıştır; CONSTRAINTS.md'deki kalite çizgisini zayıflatma.
- **Ask first:**
  - Yeni crate/dependency eklemek veya mevcut bağımlılığı yükseltmek.
  - `plugin.json`, süreç protokolü, `PluginBlock` türleri, `plugins` ayar şeması
    veya plugin id kurallarını V1 kapsamı dışında değiştirmek; yeni host bileşeni
    eklemek.
  - Güvenlik modelini değiştirmek (sandbox, izin, imza, ek onay), uzak
    katalog/otomatik güncelleme veya aynı plugin'ten çoklu instance eklemek.
  - Pomodoro'nun mevcut davranışını/veri yolunu/kapısını değiştirmek; SnapIt, Notes
    veya Tools yüzeylerine dokunmak; suite'in ortak sözleşmelerini (apps.json,
    door, settings schema) bu özelliği belgelemek dışında değiştirmek.
  - Test silmek/atlamak, CI veya yapı yapılandırmasını değiştirmek, yeni bir
    exception eklemek.
- **Never:**
  - Plugin kodunu Station sürecine yüklemek; plugin'in serbest GPUI/HTML/JS
    getirmesine izin vermek veya doğrulanmamış blokları çizmek.
  - Etkinleştirme/ekleme/Station açılışında üçüncü taraf plugin sürecini
    başlatmak; aynı plugin için ikinci süreç açmak; otomatik yeniden başlatma
    döngüsü kurmak; disable/remove/çıkışta süreç yetimi bırakmak.
  - Kullanıcının kaynak plugin klasörünü veya plugin verisini silmek; var olan id'yi
    sessizce ezmek.
  - Pomodoro'yu rail'den seçince `warp-pomodoro` başlatmak; kapatınca çalışan
    Pomodoro uygulamasını öldürmek; Pomodoro verisini Station'a taşımak.
  - V1'de ek güvenlik onayı/uyarı adımı veya sandbox zorunluluğu getirmek:
    kullanıcı eklediyse plugin kendi yetkileriyle çalışır.
  - Sır, token veya kişisel yol commit etmek; testlerde gerçek `~/.warp`'a
    dokunmak.

## Success Criteria

- Settings → Plugins bölümü vardır; birinci taraf katalogda Pomodoro görünür;
  Suite apps'ta eski Pomodoro anahtarı yoktur; Notes/SnapIt satırları değişmemiştir.
- Geçerli bir yerel plugin klasörü Ayarlar'dan eklenince `plugin.json` doğrulanır,
  paket `~/.warp/station/plugins/<id>/` altına kopyalanır, plugin etkin olur ve
  rail'de görünür; kaynak klasör değişmez, süreç henüz başlamaz. Tüm geçersiz
  paketler açık hatayla reddedilir ve hiçbir kısmi durum bırakmaz.
- Etkin pluginler rail'de Summary ile Tools arasında, Pomodoro ilk sırada, yerel
  pluginler eklenme sırasında görünür. Üçüncü taraf plugin ilk seçimde tam bir kez
  başlar; sonraki seçimler/eylemler aynı süreci kullanır; uygulama açılışında
  kendiliğinden başlamaz.
- Gömülü sayfa plugin'in gönderdiği Markdown/list/status/actions bloklarını
  Station bileşenleriyle çizer; action/list tıklaması `invoke` gönderir ve dönen
  görünümü uygular; `window: true` ise “Open window” `open_window` çağırır; bozuk
  yanıt/çökme sayfada hata + Retry gösterir, UI'ı bloklamaz.
- Devre dışı bırakma üçüncü taraf süreci durdurur, rail girişini kaldırır ve açık
  sayfayı Repos'a düşürür; etkinleştirme rail'i geri getirir ama süreci başlatmaz;
  kaldırma Station kopyasını siler, kullanıcının kaynağını ve plugin verisini
  korur. Station çıkışında yönetilen süreç kalmaz.
- Pomodoro plugin olarak çalışır: yeni kurulumda etkindir; eski
  `pomodoro.enable_pomodoro=false` tercihi korunur; rail'de tek girişi vardır;
  sayfası, pasif seçim davranışı, Start/Pause/Skip/Reset, “Open Pomodoro”, kapı ve
  veri yolları değişmez; kapatmak çalışan uygulamayı öldürmez.
- Tools bölümü etkin tool plugin'lerini listeler ve sayfalarını çizer; beş eski
  araç native plugin olarak davranışlarını korur (bkz. SPEC-tools-plugins.md).
  Tasarım token kapıları geçer; yeni UI'da sabit renk/kopya şekil yoktur.
- `cargo test --locked`, core testleri, clippy, fmt, design-token ve version
  komutları geçer; yeni testler plugin akışlarını kapsar; test sayısı düşmez,
  atlanan test yoktur, yeni `#[allow]`/stub eklenmemiştir.
- README, `docs/plugins.md` ve suite ayar şeması dokümanı plugin desteğini doğru
  anlatır.

## Out of Scope (Deferred)

- SnapIt'ın plugin'e taşınması — bu madde [SPEC-tools-plugins.md](SPEC-tools-plugins.md)
  delta'sı ile kapsam içine alınmıştır; SnapIt native plugin olmuştur.
- Uzak marketplace, URL'den kurulum, otomatik güncelleme veya yerinde sürüm
  yükseltme (V1: kaldır + yeniden ekle).
- Aynı plugin'ten çoklu instance.
- Sandbox, izin listesi, imzalama ve ek güvenlik onayı.
- Plugin'in kendi gömülü UI'sını keyfi GPUI kodu/HTML/JS olarak getirmesi.
- Form alanları, grafikler, özel ikonlar/resimler ve repo listesinin tam
  etkileşimli hali dahil ek host bileşenleri; bunlar ihtiyaç oldukça ayrı delta
  spec ile eklenir.
- Plugin'e ait ayarların Station içinde düzenlenmesi veya Pomodoro ayarlarının
  Station'a taşınması; plugin ayarları plugin'in kendi verisinde/kendi penceresinde
  kalır.
- `warp-pomodoro`, `warp-snapit`, `warp-notes` uygulamalarında davranış/veri
  değişikliği.
- Plugin sıralamasını kullanıcının sürükle-bırakla değiştirmesi; V1 sırası
  birinci taraf Pomodoro + eklenme sırasıdır.

## Open Questions

Yok — V1 kapsamı, modül sınırları ve yukarıdaki davranış kararları onay için
yeterlidir. Uygulama sırasında yeni bir ürün kararı gerekirse önce bu spec
güncellenir.
