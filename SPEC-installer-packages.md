# Spec Delta: Installer-Managed Packages (Apps + Plugins)

Status: implemented (2026-12-27; approved 2026-12-26)
Tarih: 2026-12-26
Ana spec: [SPEC.md](SPEC.md) — Station Plugin Desteği — V1
Capability map: [spec/capability-map-installer-packages.md](spec/capability-map-installer-packages.md)
Modüller: `installer-packages`, `plugin-delivery`, `station-packages`

> **Superseded in part:** `plugin:pomodoro` artık `app:warp-pomodoro` bağımlılığı
> olmayan native bir paket olarak gelir; paket kaynağı Station reposundaki
> `plugins/pomodoro` Cargo crate'idir ve Installer native kütüphaneyi derleyip
> paketler. Bu değişiklikler [SPEC-pomodoro-native-plugin.md](SPEC-pomodoro-native-plugin.md)
> delta'sındadır; `app:warp-pomodoro` app pin'i ve app paketi bu delta ile
> kaldırılmıştır. Diğer paket/kurulum/aktivasyon sözleşmeleri bu spec'teki gibi
> kalır.

Bu delta, `SPEC.md`'de tanımlanan plugin desteğini Warp Installer ile
bütünleştirir ve Warp Installer'a uygulama + plugin paketleri için birleşik bir
kurulum/aç-kapat (kur/kaldır) yüzeyi ekler. Gerçek aktivasyon Station'da, mevcut
Suite apps ve Plugins bölümlerinde kalır. Ana spec'in bu delta ile çelişmeyen tüm
kararları geçerlidir.

## Objective

Kullanıcı Warp Installer CLI'ında yayınlanan ve yerel paketleri tek bir listede
görsün; her paketi açıp kapatabilsin (bu makineye kursun / kaldırsın). Bu kapsam
hem uygulamaları hem plugin'leri, hem de tüm kaynakları (kanal, suite release,
yerel build, Station'a yerel eklenen plugin) içerir.

Kurulum ile aktivasyon iki ayrı sorumluluktur:

- **Warp Installer** paketin bu makinede kurulu olup olmamasını, dosyalarını,
  bağımlılıklarını ve kaynağını yönetir.
- **Station** kurulu paketleri mevcut **Suite apps** ve **Plugins** bölümlerinde
  etkinleştirir/devre dışı bırakır; plugin süreçlerini, rail'i ve sayfaları bu
  aktivasyona göre çalıştırır. Installer'daki `on` işlemi bir paketi
  aktifleştirmez.

Hedef kullanıcılar: suite komut satırı aracını kullanan geliştiriciler/ekip
üyeleri, plugin yazanlar ve Station'da paketleri etkinleştiren son kullanıcılar.

Bu deltanın başarısı: kullanıcı CLI'da tek bir paket listesinden uygulama ve
plugin'leri açıp kapatabilir; plugin'ler de uygulamalar gibi tam paket yaşam
döngüsüne (build/package, publish, update, install, uninstall, suite release)
sahiptir; birinci taraf plugin'lerin uygulama paketi bağımlılığı Installer
üzerinden kurulur; Station aynı paket durumunu okuyup gerçek aktivasyonu kendi
bölümlerinde yapar; mevcut Installer komutları ve Station'ın onaylı V1 plugin
davranışları (belirtilen değişiklikler dışında) korunur.

## Current Behavior

### Station plugin V1

- [SPEC.md](SPEC.md) V1, Station'ın yerel plugin paketlerini kendi yönettiği bir
  model tanımlar: paket `~/.warp/station/plugins/<id>/` altına kopyalanır,
  `plugins.installed` / `plugins.enabled` Station ayarlarında tutulur, Ayarlar →
  Plugins bölümü ekleme, etkinleştirme ve kaldırma sunar, rail'de canlı sayfa
  açılır, Pomodoro birinci taraf plugin'dir.
- V1'in yalnızca **Task 1**'i (manifest ve deklaratif görünüm sözleşmesi)
  tamamlanmıştır. Task 2 ve sonrası uygulanmamıştır; bu delta için duraklatıldı.
- V1 açıkça uzak dağıtımı, otomatik güncellemeyi ve Warp Installer entegrasyonunu
  kapsam dışı bırakmıştı. Bu delta o sınırı genişletir.
- Station'da uygulama aktivasyonu bugün Suite apps bölümündeki özellik
  anahtarlarıdır (ör. Notes, Pomodoro, SnapIt); bunlar kurulum durumu değildir.
  V1 planı Pomodoro'yu Suite apps'tan Plugins'e taşımaktadır.

### Warp Installer

- `warp-installer` (`../warp-suite/tools/warp-installer`) yalnızca bir
  CLI/engine'dir; GUI'si yoktur. Kurulum durumu `~/.warp/channel-state.json`
  (kanal/yerel uygulamalar), `~/.warp/bundle-install.json` (combined suite
  bundle) ve `~/.warp/apps.json` (uygulama çalıştırma kaydı) arasında dağılmıştır.
- Bugün yalnızca uygulama paketleri vardır. Plugin paketi, paket bağımlılığı,
  paket listeleme ve paket düzeyinde aç/kapat yoktur.
- `install --bundle` bütün combined suite'i kurar; `uninstall` bireysel uygulama
  (`--app`), hepsi (`--all`) veya bütün bundle (`--bundle`) içindir. Combined
  bundle ile channel/local kurulumlarının karıştırılmaması gibi kurulum kipi
  kuralları geçerlidir.
- Kanal manifesti (`manifest.json`) yalnızca uygulama girdileri taşır; suite
  release paket indeksi ve plugin paketi yoktur.
- Yerel plugin'ler Installer tarafından görülmez; Installer onları listeleyemez
  veya kaldıramaz.

### Mevcut geçiş durumu

- V1'in Station tarafından yapılan paket kurulumu henüz uygulanmadığından bu
  delta için kullanıcı plugin kurulum verisi taşıma yükü yoktur. Buna karşılık
  mevcut `pomodoro.enable_pomodoro` ve uygulama aktivasyon ayarları korunur.
- `SPEC.md`'nin plugin runtime/UI/Pomodoro kararları, burada açıkça değiştirilen
  kurulum/kayıt/aktivasyon sınırları dışında geçerli kalır.

## New Behavior

**Modül izleme:** `installer-packages` (§2–§4, §7), `plugin-delivery` (§5),
`station-packages` (§6); ortak komut/yapı/test/sınır kararları §8–§13'tedir.

### 1. Terimler ve paket kimliği

- **Paket**: bir uygulama ya da plugin'in Installer tarafından
  kurulabilir/kaldırılabilir birimidir.
- **Açık / kapalı (`on` / `off`)**: sırasıyla bu makineye **kurulu** ve **kurulu
  değil**. Aktivasyonla (`enable` / `disable`) karıştırılmaz.
- **Kurulu**: paket kaydında `installed` durumunda olan ve dosyaları doğrulanmış
  paket. **Aktif**: Station'da etkinleştirilmiş ve runtime'ı çalışan/çalışabilen
  kurulu paket. Kurulu ama pasif paket normaldir.
- **Kanonik paket kimliği**: `<kind>:<id>`.
  - Uygulamalar: `app:<app-id>` (ör. `app:warp-notes`, `app:warp-snapit`).
  - Plugin'ler: `plugin:<plugin-id>` (ör. `plugin:pomodoro`).
  - Yeni `packages` komutları yalnızca kanonik kimlik kabul eder. Mevcut
    uygulama komutlarındaki `--app <name>` gibi argümanlar uygulama adı olarak
    kalır.
- **Kaynaklar**: `channel`, `suite`, `local-build`, `local-plugin`.
- Id'ler ilgili türün kurallarına uyar; paket kaydı aynı `kind:id` ile tek
  kayıt tutar. Yerel plugin için `pomodoro` gibi ayrılmış bir id kullanılamaz.

### 2. Birleşik paket kaydı ve sahiplik

- Kurulu paketlerin tek kanonik durumu `~/.warp/packages.json` dosyasıdır
  (`schema_version: 1`). Hem `warp-installer` engine'i hem Warp Station bu dosyayı
  `warpui-kit-platform` içindeki paylaşılan **paket kaydı API'si** üzerinden
  okur/yazar; başka hiçbir kod dosyayı doğrudan yazmaz. API atomik değiştirme ve
  kilitleme sağlar.
- Kayıt, her kurulu paket için paket kimliği, tür, ad, sürüm, platform, kaynak
  (kanal adı, bundle yolu, yerel payload kökü veya yerel plugin klasörü),
  bağımlılıklar, kurulu dosyalar, çalıştırılabilir yol ve plugin ise kurulum
  klasörünü, ayrıca yeniden kurulabilir yerel kaynak bilgisini tutar. **Aktivasyon
  durumu bu dosyada değildir.**
- Yazma sahipliği:
  - **Installer** tüm uygulama paketlerini ve Installer üzerinden kurulan tüm
    plugin paketlerini (kanal, suite, yeniden kurulan yerel plugin) yazar.
  - **Station** yalnızca kullanıcının **Add plugin** akışıyla eklediği
    `local-plugin` kaynaklı plugin paketini, aynı paylaşılan API üzerinden
    yazabilir. Başka bir paket kaydını yazamaz.
  - **Aktivasyon** her zaman Station'ın ayarlarındadır. Installer aktivasyon
    durumuna hiçbir komutla dokunmaz.
  - `~/.warp/apps.json` uygulama çalıştırma kaydı olarak Installer'ın tek yazarlı
    sözleşmesini korur; paket kaydı ayrı bir sözleşmedir.
- Kayıt bozuk/okunamıyorsa: Installer komutu net hatayla durur; Station çökmez,
  paket durumunu "okunamadı" olarak gösterir ve aktivasyon yüzeyini kapatır.
  Kayıt onarılmadan tahmini kurulum/aktivasyon yapılmaz.
- Mevcut Installer durumlarıyla uyum:
  - Kanal/yerel uygulama kurulumları ve combined bundle kurulumları paket kaydına
    yansıtılır. Yeni ve eski Installer komutları aynı paket gerçeğini paylaşır;
    bir komutun kurduğu paket diğerinde yanlışlıkla "kurulu değil" görünmez.
  - Eski `channel-state.json`, `bundle-install.json` ve yeni `packages.json`
    arasındaki geçiş ilk çalıştırmada yapılır. Hangi ayrıntının hangi dosyada
    tutulduğu plan aşamasında belirlenir; kullanıcıya görünen sözleşme tek
    paket = tek kurulum durumudur.
  - Paket indeksi taşımayan eski combined bundle'lar eski toplu kurulum/kaldırma
    davranışını korur; tekil paket aç/kapat yalnızca paket indeksli yeni suite
    release'lerde ve yeni `packages` komutlarıyla mümkündür (bkz. Open Questions).

### 3. Kaynaklar

| Kaynak | Uygulama | Plugin | Kullanılabilirlik | `on` | `off` |
| --- | --- | --- | --- | --- | --- |
| `channel` | Evet | Evet | Yapılandırılmış kanal manifesti (varsayılan kanal veya `--channel`) | Kanal artifact'ını indir/doğrula/kur | Kurulu kopyayı kaldır |
| `suite` | Evet | Evet | Kurulu combined suite bundle'ın kayıtlı kaynak yolu | Paket indeksinden tekil paketi kur | Pakete ait dosyaları kaldır; diğerleri kalır |
| `local-build` | Evet | Hayır | Suite checkout'un `dist/<platform>/<app>/` yerel payload'ı | Mevcut yerel kurulum yolunu kullan | Kurulu kopyayı kaldır |
| `local-plugin` | Hayır | Evet | Station'a yerel eklenmiş / kaydı bilinen plugin kaynağı | Kayıtlı kaynak klasörden yeniden kur | Kurulu kopyayı kaldır; kaynak kaydı ve veri kalır |

- **Kanal**: paketler, yapılandırılmış kanal manifestinden gelir. Kanal manifesti
  `apps` yanında opsiyonel bir `plugins` bölümü taşır (bkz. plugin paketleri).
  Varsayılan kanal yoksa veya paket o kanalda yoksa hata; `--channel <name>`
  seçimi kullanılabilir. Artifact boyut/digest doğrulaması mevcut kanal
  davranışıyla aynıdır.
- **Suite release**: yeni combined suite bundle, hangi paketlerin hangi dosyalara
  sahip olduğunu ve bağımlılıklarını listeleyen bir **paket indeksi** içerir
  (`install --bundle` bunu okur ve paket kaydına işler). Kaynak bundle'ın
  çıkarılmış klasörü kaydedilir; tekil `on` bu klasörden yapılır. Bundle klasörü
  artık yoksa `off` yine çalışır, `on` için "kaynak yok" hatası ve yol gösterimi
  verilir. `uninstall --bundle` bütün bundle'ı kaldırmaya devam eder.
- **Local build**: yüklenmiş yerel payload'lar kaynak olur. `on` bir payload yoksa
  otomatik build yapmaz; önce `warp-installer install --local --build` /
  `build --app` çalıştırılmasını söyleyen bir hatayla durur. Kurulum mevcut yerel
  kurulum yolu ve dizinleriyle aynıdır.
- **Local plugin**: Station'daki **Add plugin** ile eklenen yerel plugin paketleri
  bu kaynaktır. Kaynak klasör yolu paket kaydında saklanır; paket kapalıyken de
  bilinen yerel kaynak olarak kalır. `on` bu klasörden yeniden kurar; klasör yoksa
  hata verir. Plugin verisi (`plugin-data/<id>/`) `off` sırasında silinmez.
- **Uygulama kurulum kipleri**: uygulama paketleri (app) için mevcut combined
  bundle ↔ channel/local ayrımı korunur; bir kipteki uygulama paketini diğer
  kiple aynı anda karıştırılmaz. Yeni `packages` komutu bu kurala uyar ve
  gerekirse kullanıcıyı önce mevcut bundle'ı kaldırmaya/kip değiştirmeye yönlendirir.
  Plugin paketleri bu uygulama kipi ayrımından bağımsızdır ve birbirleriyle
  (id çakışması olmadıkça) yan yana kurulabilir.

### 4. Installer CLI: `packages` grubu

Yeni komut grubu:

```sh
warp-installer packages list [--installed|--available] [--kind app|plugin] [--channel NAME]

warp-installer packages on <package-id> [--source channel|suite|local-build|local-plugin]
                                         [--channel NAME] [--dry-run] [--yes]

warp-installer packages off <package-id> [--dry-run] [--yes]
```

Örnekler:

```sh
warp-installer packages list
warp-installer packages list --installed
warp-installer packages list --kind plugin
warp-installer packages on app:warp-notes
warp-installer packages on plugin:pomodoro --dry-run
warp-installer packages on app:warp-notes --source local-build
warp-installer packages off plugin:pomodoro
warp-installer packages off plugin:pomodoro --yes
```

- **`packages list`**: her paket için kanonik id, tür, ad, sürüm, kaynak(lar),
  kurulum durumu (`installed` / `not installed`), uygulanabilir platform ve
  `requires` bilgisini gösterir. Kurulu paketler her zaman listelenir; kurulu
  olmayan paketler bilinen kaynaklardan (kanal manifesti, suite bundle, yerel
  payload, kayıtlı local-plugin) listelenir. Kaynağı bulunamayan yerel paketler
  komutu hata vermeye zorlamaz; kaynak "unavailable" olarak görünür.
- **`packages on <id>`**:
  - Zaten kuruluysa hiçbir şey değiştirmez ("already installed") ve başarıyla
    döner. Kaynak değiştirmek için önce `off`, sonra `on` kullanılır.
  - Kurulu değilse paket ve eksik bağımlılıklarını kurar. Bağımlılıklar önce
    paketin kaynağından, orada yoksa katalogdaki tek anlamlı kaynaktan çözülür;
    kaynak belirsizse veya sağlanamıyorsa işlem **hiçbir değişiklik yapmadan**
    hata verir.
  - Paket birden fazla kaynaktan kullanılabilir ve `--source` verilmediyse
    belirsizlik hatası verir ve mevcut kaynakları listeler. Tek kaynak varsa
    otomatik seçilir. `--channel` yalnızca `channel` kaynağıyla anlamlıdır.
  - Artifact digest/boyut doğrulaması, mevcut Installer kurallarıyla yapılır.
    Kurulum dosya ve paket kaydı güncellemesi tek bir paket işlemi olarak
    sonuçlanır; başarısız işlem paketi `installed` göstermez ve yeni kurulan
    dosyaları temizler.
  - Kurulum öncesi çalışan ilgili suite uygulamaları/CLI'ları ve plugin
    süreçleri mevcut kapatma sözleşmesiyle (soru veya `--yes`, etkileşimsiz
    oturumda `--yes` zorunlu) kontrol edilir.
  - **Aktivasyonu değiştirmez.** Station'da yeni bir plugin kaydı yoksa paket
    pasif kalır; Station'ın kendi varsayılanı/mevcut tercihi neyse o uygulanır.
  - `--dry-run` yalnızca çözülecek paketleri, kaynakları ve yapılacak işlemleri
    yazdırır; hiçbir dosya/ayar değiştirmez.
- **`packages off <id>`**:
  - Kurulu değilse "already off" ile başarıyla döner (idempotent).
  - Kurulu bir pakete bağımlı başka bir paket varsa **hiçbir şeyi kaldırmadan**
    hata verir ve bağımlı paketleri listeler. Bağımlıları kaldırmak ayrı bir
    bilinçli işlemdir; otomatik cascade yoktur.
  - Bağımlılıklarını kendiliğinden kaldırmaz; `off` yalnızca hedef paketi
    kaldırır. Bağımlılık olarak kurulmuş bir uygulama paketi, başka bir nedenle
    gerekli değilse kullanıcı tarafından ayrıca kapatılabilir.
  - Çalışan ilgili süreçler kapatma sözleşmesiyle durdurulur; pakete ait dosyalar,
    uygulama kaydı girdileri ve `installed` kaydı kaldırılır. Kullanıcı verileri
    (`plugin-data/<id>/`, uygulama ayarları), yerel plugin kaynak kaydı ve
    Station aktivasyon tercihleri korunur.
- **Mevcut komutlarla uyumluluk**:
  - `install`, `update`, `uninstall`, `install --bundle`, `install --local`,
    `channel`, `suite`, `build`, `setup`, `sync`, `status` ve `list` komutları
    korunur. Paket durumunu değiştiren mevcut yollar da aynı paket kaydını günceller;
    eski ve yeni komutlar aynı paket hakkında çelişkili durum oluşturmaz.
  - `update --channel` mevcut uygulama güncellemesine ek olarak kanal kaynaklı
    plugin paketlerini de günceller; `--app` mevcut uygulama filtresidir. Plugin'e
    özel işlemler için `packages on/off` kullanılabilir.
  - `uninstall --app` / `--all` / `--bundle` mevcut kapsam ve davranışlarını
    korur; plugin kaldırma `packages off plugin:<id>` ile yapılır.
  - Mevcut Installer hata/çıkış sözleşmesi (`warp-installer: <cause>`, sıfır dışı
    çıkış) geçerlidir.
- **Çıktı**: listeleme insan-okur satırlar üretir; `on`/`off` yapılan işlemi
  (kuruldu/kaldırıldı/zaten kurulu/kaynak/bağımlılıklar) açıkça yazar. Sessiz
  başarı veya sessiz kısmi durum yoktur.

### 5. Plugin paketleri ve tam yaşam döngüsü

- **Paket biçimi**: bir plugin paketi kökünde `plugin.json` ve isteğe bağlı
  platform çalıştırılabilir dosyaları/varlıkları bulunan bir klasör/arşivdir.
  Plugin paketleri kanonik `plugin:<id>` kimliğiyle kaydedilir.
- **Manifest genişletmesi**: V1 `plugin.json` sözleşmesine `requires` alanı eklenir
  ve `executable` bazı durumlarda opsiyonel olur. Şema sürümü 1 kalır; yeni
  alanlar geriye dönük uyumludur:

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

  > **Superseded in part:** `plugin:pomodoro` artık native bir pakettir;
  > `library`/`abi_version` alanları [SPEC-pomodoro-native-plugin.md](SPEC-pomodoro-native-plugin.md)
  > delta'sı ile eklenmiştir. `requires` alanı diğer paketler için geçerlidir
  > (ör. `plugin:snapit` → `app:warp-snapit`).

  - `requires`: kanonik paket kimliği dizisi; yalnızca `app:` ve `plugin:`
    kimlikleri, kendine bağımlılık yok, tekrar yok. Bağımlılık döngüleri
    Installer tarafından publish/install sırasında reddedilir.
  - `executable`: current platform için en az bir girdi, mevcut V1 kurallarıyla
    (paket içinde, göreli, dosya mevcut, Unix'te çalıştırılabilir) doğrulanır.
    `executable` yoksa ve `library` de yoksa `requires` boş olamaz. İkisi
    birlikte de olabilir.
  - `requires` dolu ve `executable`/`library` yoksa paket **app-backed**
    plugin'dir; runtime kodu Station'ın yerleşik adapter'ından gelir. Yerleşik
    Pomodoro adapter'ı SPEC-pomodoro-native-plugin.md ile kaldırılmıştır;
    adapter'ı olmayan app-backed paket Station'da aktive edilemez ve açık bir
    hatayla reddedilir.
  - Id, ad, sürüm, açıklama, `window` ve bilinmeyen alan kuralları V1'deki gibidir.
- **Birinci taraf plugin paketleri**: suite paket yapılandırması uygulamaların
  yanında plugin paketi girdileri kazanır; her girdi plugin paketinin kaynağını
  ve `requires` listesini taşır. `plugin:pomodoro` birinci taraf native pakettir:
  `plugins/pomodoro` crate'inden derlenir, `requires = []` taşır ve `library` +
  `abi_version: 1` içerir (bkz. [SPEC-pomodoro-native-plugin.md](SPEC-pomodoro-native-plugin.md)).
  `app:warp-pomodoro` app paketi ve Station'ın yerleşik Pomodoro adapter'ı
  kaldırılmıştır. Tools plugin'leri de aynı mekanizmayla native paketlerdir
  (bkz. [SPEC-tools-plugins.md](SPEC-tools-plugins.md)).
- **Tam yaşam döngüsü**:
  - **build/package**: suite kaynağı olarak tanımlı plugin paketleri uygulamalar
    gibi paketlenir (platform arşivi, sürüm, fingerprint, değişen-only build).
    Native birinci taraf plugin paketi yalnız `plugin.json` ve geçerli
    platformun `library` yolundaki derlenmiş kütüphaneyi taşır.
  - **channel publish**: plugin paketleri kanal manifestinin yeni `plugins`
    bölümüne yayınlanır; artifact/digest/boyut/retention kuralları uygulamalarla
    aynıdır, artifact alanı plugin paketleriyle çakışmayacak şekilde ayrılır.
    Eski Installer istemcileri `plugins` alanını yok sayar; uygulama yayınları
    etkilenmez. Kanal manifesti `schema_version: 1` kalır ve `plugins` alanı
    opsiyoneldir.
  - **suite release**: `suite assemble` combined bundle'a plugin paketlerini ve
    paket indeksini ekler; `install --bundle` bunları paket kaydına işler.
  - **update/install/uninstall**: kanal `update` komutu plugin paketlerini de kurar ve
    günceller; `packages on/off` tüm kaynaklardan plugin paketlerini kurar/kaldırır;
    plugin paketleri Station'ın plugin klasörüne kurulur (aşağıda).
  - **Yayıncılık kapsamı**: plugin paketleri suite kaynakları olarak (birinci
    taraf veya suite yapılandırmasına eklenmiş üçüncü taraf) aynı hattan geçer;
    ayrı bir üçüncü taraf mağaza/başvuru akışı bu deltada yoktur. Station'daki
    yerel plugin ekleme akışı paketi otomatik olarak kanala yayınlamaz.
- **Kurulum yolları**: plugin paketi `~/.warp/station/plugins/<plugin-id>/`
  altına kurulur (V1 yolu korunur); varsa çalıştırılabilir dosya paket içindeki
  manifestten çözülür. Plugin verisi `~/.warp/station/plugin-data/<plugin-id>/`
  altında kalır ve `off` sırasında silinmez.
- **Yerel plugin ekleme**: Station'daki **Add plugin** UI'ı korunur. Kullanıcı
  klasör seçtiğinde Station aynı plugin paket sözleşmesiyle doğrular, kurulumu
  paylaşılan paket katmanı API'si üzerinden yapar (kurulu kopya + `local-plugin`
  kayıtlı paket) ve başarılı eklentiyi Station'da etkinleştirir. Bu kayıt
  Installer'ın paket listesinde görünür; `packages off` kaldırır, `packages on`
  kayıtlı kaynak klasörden yeniden kurar. Kaynak klasör veya plugin verisi
  Installer tarafından silinmez.
- **Bağımlılık yönetimi**:
  - `packages on plugin:<id>` (ve `update`/`install`/`suite` yolları) eksik
    `requires` paketlerini kaynak kuralına göre otomatik kurar; bağımlılık
    sağlanamazsa plugin paketi kurulmaz.
  - Hedef paket başka bir kurulu paketin bağımlılığıysa `packages off` kaldırmayı
    reddeder ve bağımlıları listeler. Önce bağımlı kapatılmalıdır. Bağımlıyı
    kapatmak bağımlılığı kaldırmaz.
  - Bir plugin paketi için `requires` ile bildirilen uygulama paketi kurulu
    değilse Station o plugin'i aktive etmez ve açık hata gösterir.
- **Bağımlılık/uygulama kipi etkileşimi**: plugin paketleri uygulama paketlerinin
  combined-bundle/channel/local kip ayrımından bağımsız kaydedilir; bir plugin
  paketi app bağımlılığını kendi kapsamında çözer.

### 6. Station'da aktivasyon ve V1 ile uzlaşma

- **Kurulu paket görünümü**: Station paket kaydını paylaşılan API'den okur.
  Kurulu olmayan paketler Suite apps/Plugins bölümlerinde gösterilmez; kullanıcı
  kurulu paketleri etkinleştirebilir. Kurulu olmayan bir paket için aktivasyon
  isteği kabul edilmez.
- **Suite apps**: mevcut bölüm ve anahtarlar korunur; bunlar uygulama
  **aktivasyonudur**, kurulum değildir. Bir uygulama paketi kuruluysa ilgili
  satır/anahtar görünür ve etkinlik ayarı uygulanır; kurulu değilse satır
  gösterilmez. Uygulama paketi Installer tarafından kaldırılınca Station satırı
  kaldırır; Station'daki aktivasyon tercihi (ör. Notes'u etkin tutma) silinmez,
  paket yeniden kurulduğunda yeniden uygulanır. Station'da aktivasyon yüzeyi
  olmayan uygulamalar yalnızca kurulu/kapalı paket olarak kalır.
- **Plugins**: bölüm, paket kaydındaki kurulu plugin paketlerinden oluşturulur
  (V1'deki Station `plugins.installed` listesi yerine). Her satırda ad/sürüm,
  gerekli paketler ve **etkinleştirme anahtarı** bulunur. Etkinleştirme durumu
  Station ayarlarındaki `plugins.enabled` haritasında tutulur; Installer bu
  ayarlara dokunmaz.
  - **Varsayılan**: Installer'ın `on` işlemi plugin'i etkinleştirmez. Yeni bir
    plugin paketi için Station'da etkinleştirme kaydı yoksa paket pasiftir.
    V1'de onaylanan Pomodoro istisnası (`pomodoro.enable_pomodoro`; yoksa
    varsayılan açık) geriye dönük uyum için korunur.
  - **Add plugin**: bölümdeki **Add plugin** eylemi korunur. Başarılı bir yerel
    plugin ekleme, kurulumu paket katmanı üzerinden yapar ve plugin'i
    **etkinleştirir** (kullanıcının Station içindeki açık eylemi). Installer
    paketi görür.
  - **Remove**: paket kaldırma Installer'a (`packages off plugin:<id>`) aittir;
    Station'ın Plugins bölümünde **Remove** eylemi bulunmaz. V1 planındaki
    Station kaldırma/kopyalama akışı bu delta ile güncellenir.
  - **Etkinleştirme ve runtime**: anahtar açılınca plugin rail'de görünür ve
    mevcut V1 davranışıyla (Pomodoro pasif seçim; üçüncü taraf ilk seçimde
    başlar) çalışır; kapanınca yönetilen süreç durur, rail/sayfa kalkar, plugin
    verisi korunur. Kurulu olmayan veya `requires` paketi eksik bir plugin
    etkinleştirilemez; anahtar nedenini açıkça gösterir.
  - **Kaldırma/yeniden kurma**: Installer plugin paketini kaldırdığında Station
    (paket kaydı değişimini görünce) yönetilen süreci durdurur, rail/sayfayı ve
    poll'u kaldırır; etkinleştirme tercihi silinmez, paket yokken etkisiz kalır.
    Paket yeniden kurulduğunda kayıtlı tercih yeniden uygulanır. Paket kaldırma
    öncesi Installer çalışan ilgili süreçleri kapatma sözleşmesiyle durdurur.
- **Birinci taraf Pomodoro**: `plugin:pomodoro`, `plugins/pomodoro` crate'inden
  derlenen native bir pakettir; `requires` listesi boştur ve `app:warp-pomodoro`
  app paketi ile Station'ın yerleşik Pomodoro adapter'ı kaldırılmıştır (bkz.
  [SPEC-pomodoro-native-plugin.md](SPEC-pomodoro-native-plugin.md)). Pomodoro'nun
  rail konumu, Plugins'ten etkinleştirilmesi, `enable_pomodoro` geçişi ve
  varsayılan etkinliği korunur; sayfa generic native ekran renderer'ıyla
  çizilir ve timer/veri `~/.warp/station/plugin-data/pomodoro/` altında plugin'e
  aittir. Ayrı `warp-pomodoro` uygulaması, "Open Pomodoro" ve eski
  `~/.warp/pomodoro` verisi yoktur.
- **Değişikliklerin görünmesi**: Station, paket kaydını başlangıçta, pencere
  odağı döndüğünde/Ayarlar bölümleri açıldığında ve çalışırken kısa periyodik
  kontrolde yeniden okur. Installer'ın kurulum/kaldırması Station'ı yeniden
  başlatmayı gerektirmez; yeni kurulan paket en geç bir sonraki kontrolde
  görünür, kaldırılan paketin runtime'ı temizlenir.
- **V1 planıyla uzlaşma**:
  - V1'deki Station plugin kurulum/kayıt sorumluluğu (`plugins.installed`, plugin
    klasörüne kopyalama, Installer dışı kurulum) bu delta ile paket katmanına
    taşınır. Station plugin `runtime`'ı kurulu plugin paketlerini paket kaydından
    tüketir; `plugins.enabled` aktivasyon haritası olarak kalır.
  - `plugin-settings`: Aktivasyon anahtarları ve **Add plugin** kalır; **Remove**
    Installer'a taşınır; kurulu plugin listesi paket kaydından gelir.
  - `pomodoro-plugin`: `plugin:pomodoro`, `app:warp-pomodoro` bağımlılığı
    olmadan native birinci taraf plugin paketi olur; `enable_pomodoro` geçişi ve
    varsayılan etkinlik korunur (bkz. SPEC-pomodoro-native-plugin.md).
  - `plugin-ui`: rail ve deklaratif sayfa davranışı aynı kalır; etkin plugin
    kümesi Station aktivasyonundan, kurulu plugin kümesi paket kaydından gelir.
  - Mevcut `tasks/plan.md` ve `tasks/todo.md` bu delta spec'i onaylandıktan sonra
    güncellenecektir; uygulama sırası ve Task 2+ bu delta ile yeniden yazılır.

### 7. Mevcut komutlarla uyumluluk (özet)

- `warp-installer setup`, `sync`, `build`, `kit`, `channel`, `update`, `install`,
  `uninstall`, `status` ve registry komutları (`register`, `ensure`, `set`,
  `list`, `doctor`) komut adları ve temel kullanıcı sözleşmeleriyle kalır.
- Yeni `packages` grubu, mevcut komutların paket durumunu tek kayıtta birleştiren
  üst katmanıdır. Hangi komutun hangi eski durum dosyasını yazmaya devam edeceği
  plan aşamasında belirlenir; tüm yollar paket kaydını tutarlı bırakmalıdır.
- Mevcut uygulama kurulum kipleri ve güvenlik davranışları (çalışan süreçleri
  sorma/`--yes`, bundle/local kip kuralları, digest doğrulaması) korunur.

### 8. Tech Stack

- Mevcut yığın: Rust 1.100, GPUI/Station, `warp-installer` engine'i,
  `warpui-kit-platform`, serde/serde_json, zip/tar. Yeni runtime, GUI veya webview
  yoktur.
- Paylaşılan paket kaydı/API'si `warpui-kit-platform` içinde yeni bir modül
  olarak yaşar; hem `warp-installer` hem Station aynı tipleri ve atomik
  okuma/yazma yardımcılarını kullanır. Station yeni kit sürümüne pinlenmelidir;
  kit sürüm hattı ve pin güncellemesi suite sürecine göre yapılır.
- `~/.warp/packages.json` sürümlü JSON'dur; kanal manifesti `plugins` alanıyla,
  suite release paket indeksiyle genişler. Hassas veri yoktur.
- `warp-installer` CLI/sözleşme değişiklikleri engine sürüm hattını
  (`python3 scripts/meta/version.py bump-engine patch`) gerektirir; kit
  değişikliği kit hattını (`python3 scripts/meta/version.py bump-kit`)
  gerektirir. Bu bump'lar bu delta kapsamında yapılır.

### 9. Commands

Yeni kullanıcı komutları yukarıdaki `packages` grubudur. Geliştirme/doğrulama:

```sh
# Warp Suite (../warp-suite kökünden)
cargo test -p warp-installer
cargo test -p warpui-kit-platform
cargo clippy -p warp-installer --all-targets -- -D warnings
cargo clippy -p warpui-kit-platform --all-targets -- -D warnings
cargo fmt --all --check
cargo build -p warp-installer
python3 scripts/meta/version.py check

# Warp Station (bu repo kökünden)
cargo build --locked
cargo test --locked
cargo test --manifest-path crates/warp-station-core/Cargo.toml
cargo test --locked --test plugin_probe
cargo test --locked --test pomodoro_probe --test settings_probe
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
python3 scripts/version.py check
```

Not: `warp-station-core` ayrı bir paket/lockfile taşır; kendi testleri AGENTS.md
ve `SPEC.md`'deki gibi `--locked` olmadan çalıştırılır. `warp-suite` tarafında
`warp-installer` ve kit komutları suite'in paket seçicileriyle çalıştırılır.

### 10. Project Structure

**Warp Station (`warp-station`):**

```
SPEC-installer-packages.md                     → bu delta spec
spec/capability-map-installer-packages.md      → onaylı capability map
crates/warp-station-core/src/plugin/manifest.rs → requires + opsiyonel executable
crates/warp-station-core/src/plugin/packages.rs → paket kaydı görünümü / aktivasyon kuralları (yeni)
crates/warp-station-core/src/plugin/registry.rs → V1 kurulum/kopyalama sorumluluğu kaldırılır/daralır
crates/warp-station-core/src/plugin/mod.rs      → yeni public API/re-export'lar
src/store/plugins.rs                             → paket kaydı/reaktivasyon, aktivasyon haritası
src/store/mod.rs                                 → paket değişikliği gözlemi / store bağlantısı
src/ui/settings.rs                               → Suite apps/Plugins aktivasyonu, Add plugin
src/ui/window.rs                                 → kurulu+aktif plugin rail/sayfa yaşam döngüsü
src/ui/plugins.rs, src/ui/pomodoro.rs            → V1 sayfa/rail davranışı (sınırlı değişiklik)
tests/plugin_probe.rs, tests/pomodoro_probe.rs, tests/settings_probe.rs → güncelleme/yeni senaryolar
```

**Warp Suite (`warp-suite`):**

```
tools/warp-installer/src/engine/packages.rs      → paket kataloğu, kaynaklar, aç/kapat, bağımlılık (yeni)
tools/warp-installer/src/engine/plugins.rs       → plugin paketi biçimi ve yaşam döngüsü (yeni)
tools/warp-installer/src/engine/cli.rs           → packages list/on/off komutları
tools/warp-installer/src/engine/install.rs       → paket kaydı + bundle paket indeksi + tekil kaldırma
tools/warp-installer/src/engine/channel.rs       → kanal manifesti plugins bölümü, update
tools/warp-installer/src/engine/suite.rs         → suite release paket indeksi ve plugin paketleri
tools/warp-installer/src/engine/build.rs, config.rs → plugin paket kaynakları, fingerprint
tools/warp-installer/tests/                      → CLI/engine testleri (yeni + mevcut)
kits/warpui-kit-platform/src/packages.rs         → paylaşılan paket kaydı/API (yeni)
kits/warpui-kit-platform/src/lib.rs              → modül dışa açımı
suite.toml                                       → plugin paket girdileri (ör. plugin:pomodoro)
tools/warp-installer/README.md, docs/agents/delivery.md, docs/agents/settings-schema.md, README.md → güncelleme
```

- `~/.warp/packages.json` ve kanal manifesti/suite paket indeksi alan adları
  mevcut snake_case ve sürümlü JSON kurallarına uyar.
- Kanal manifesti/suite release değişiklikleri geriye dönük uyumlu olacak şekilde
  yeni alanlar ekler; eski istemciler bilinmeyen alanları yok sayar.

### 11. Code Style

- [SPEC.md](SPEC.md) Code Style ve `../warp-suite/AGENTS.md`'deki kurallar
  geçerlidir: Rust 2024, `cargo fmt`, clippy temiz, yeni `#[allow]`/stub yok,
  gpui'siz çekirdek, mevcut tema/shell bileşenleri.
- Paket kimlikleri kanonik `kind:id`, JSON alanları `snake_case`; çıktılarda
  insan-okur durum sözcükleri (`installed`, `not installed`, `unavailable`,
  `already installed`, `already off`) kullanılır.
- Paket kaydına yalnızca paylaşılan API üzerinden yazılır; komutlar dosya
  yollarını/eşikleri kopyalamaz. Hata mesajları kullanıcıya çözüm yolunu da
  söyler (`--source`, önce bağımlıyı kapat, bundle'ı kaldır, payload'ı build et).
- Installer hata kapsamı `anyhow` bağlamıyla, sessiz yutma olmadan yazılır; CLI
  `warp-installer: <cause>` ve sıfır dışı çıkış sözleşmesini korur.
- Test adları davranışı anlatır; fixture'lar DAMP ve kendi kendine yeterlidir;
  süreç/ortam kullanan testler kilit ve scratch HOME kullanır.

### 12. Testing Strategy

- **Paket kaydı/kit testleri** (`kits/warpui-kit-platform`): şema round-trip'i,
  bilinmeyen alanların korunması, atomik yazma/kilit, bozuk dosya davranışı,
  eski Installer durumundan geçiş.
- **Warp Installer çekirdek testleri**: paket kimliği/kanonikleştirme, kaynak
  keşfi, `on/off` çözümlemesi, bağımlılık sırası/çakışması, kaynak belirsizliği,
  digest doğrulaması, kopyalama/kaldırma ve geri alma, kip kuralları.
- **Warp Installer CLI testleri** (`tools/warp-installer/tests/`): geçici HOME ve
  yerel git kanal fixture'larıyla `packages list/on/off`; kanal, suite bundle,
  local-build ve local-plugin kaynaklarının her biri; bağımlılık kurulumu ve
  reddi; idempotentlik; `--dry-run`; çalışan süreç kapatma sorusu/`--yes`;
  `install --bundle` paket indeksi ve tekil kaldırma; eski komutların regresyonu;
  plugin paketlerinin build/channel/suite/update hattından geçmesi; eski
  bundle/harici durum dosyalarıyla uyum.
- **Warp Station probe'ları** (headless): paket kaydı fixture'larıyla Suite
  apps/Plugins aktivasyonu; Installer'ın `on` işleminin aktivasyonu
  değiştirmemesi; Add plugin'in paket katmanı üzerinden kurulumu + aktivasyonu ve
  Installer görünürlüğü; kurulu olmayan/bağımlılığı eksik paketlerin
  etkinleştirilememesi; Installer uninstall'ının çalışan runtime'ı temizlemesi ve
  tercihi koruması; çalışırken paket değişikliğinin yansıması; Pomodoro paketi
  bağımlılığı ve mevcut sayfa davranışı; `plugin.json` `requires`/opsiyonel
  executable testleri; `plugin_probe`, `pomodoro_probe`, `settings_probe`
  güncellemeleri.
- **Uçtan uca sözleşme testi**: scratch HOME'da bir fixture kanalından uygulama +
  plugin paketi yayınlanır, `warp-installer packages on` ile kurulur, Station
  probe'u/uygulaması paket kaydını okuyup aktivasyonu yapar; `off` sonrası
  runtime temizlenir. Ağ, gerçek kullanıcı `~/.warp`'ı veya gerçek kanal push'u
  kullanılmaz; publish testleri yerel git fixture'larıyla yapılır.
- **Kalite kapıları**: her iki reponun test/fmt/clippy/build komutları; kit ve
  engine sürüm satırlarının tutarlılığı; test sayısının azalmaması; yeni
  bastırma/stub/atlanmış test olmaması. Değişen satırlarda %80 coverage hedefi
  (mevcut durumda ölçülmüyor, gate değil).

### 13. Boundaries

- **Always:**
  - Paket listesini/kaydını tek kanonik kaynaktan üret; tüm yazmaları paylaşılan
    paket kaydı API'siyle, atomik ve kilitli yap.
  - Installer paketi kurar/kaldırır; Station yalnızca **kurulu** paketi aktive
    edebilir. Installer `on/off` aktivasyon durumunu değiştirmez.
  - Bağımlılıkları kurulumdan önce çöz/doğrula; bağımlı varken bağımlılığı
    kaldırmayı reddet; bağımlılığı otomatik kaldırma.
  - Artifact digest/boyut doğrulamasını atlama; çalışan süreçleri mevcut kapatma
    sözleşmesiyle kontrol et; hata durumunda paketi `installed` gösterme.
  - Kurulu paket dosyalarını/paket kaydını Installer'ın kendi kaldırma yoluyla
    temizle; kullanıcı verisini, yerel plugin kaynak kaydını ve aktivasyon
    tercihlerini koru.
  - Plugin paketlerini app paketleriyle aynı yaşam döngüsüne sok; birinci taraf
    plugin bağımlılığını Installer üzerinden kur; Station'ın Add plugin akışını
    paket katmanına bağla.
  - Mevcut Installer komutlarını, `apps.json` tek-yazar sözleşmesini ve V1'in
    belirtilen değişiklikler dışındaki davranışlarını koru; testleri ve
    dokümanları güncelle.
- **Ask first:**
  - Yeni crate/dependency eklemek veya mevcut bağımlılığı yükseltmek.
  - `warpui-kit-platform` paket API'sinin şeklini/sürümünü, `~/.warp/packages.json`
    şemasını, kanal manifesti `plugins` şemasını veya suite paket indeksi
    şemasını değiştirmek.
  - Mevcut Installer komutlarının kapsam/kullanıcı sözleşmesini değiştirmek
    (özellikle uygulama kurulum kipi kuralları); yeni bir kaynak türü eklemek.
  - Plugin aktivasyon varsayılanlarını veya tercihlerin kaldırma sonrası
    korunması kuralını değiştirmek.
  - Üçüncü taraf plugin mağazası, uzak plugin registry'si, otomatik yayınlama
    akışı veya Warp Installer GUI'si eklemek.
  - Yeni bir platform (Linux/Windows dışı) veya yeni bir paketleme/sıkıştırma
    biçimi eklemek.
- **Never:**
  - Installer'da `on` işlemiyle plugin/uygulama aktivasyonunu otomatik açmak
    veya Installer'ın Station aktivasyon ayarlarını yazması.
  - Station'ın uygulama paketlerini veya Installer tarafından kurulmuş plugin
    kayıtlarını yazması; `apps.json`'ı Station'ın yazması.
  - Bağımlılığı eksik bir plugin'i kurmak/aktive etmek; bağımlı varken
    bağımlılığı kaldırmak; kullanıcı verisini veya yerel plugin kaynak klasörünü
    silmek.
  - Digest doğrulamasını atlamak, doğrulanmamış artifact'ı kurmak ya da başarısız
    kurulumu kurulu göstermek.
  - Eski komutları/veri dosyalarını sessizce bırakıp paket kaydını tutarsız
    bırakmak; kullanıcı istemeden kanala yayınlamak veya paket kurup kaldırmak.
  - `SPEC.md`'nin bu deltayla açıkça değiştirilmeyen güven/veri kurallarını
    gevşetmek (plugin güven modeli, veri silmeme, tek yazar ilkeleri).

### 14. Success Criteria

- `warp-installer packages list` tüm beş kaynaktaki uygulama ve plugin paketlerini
  kanonik `kind:id` kimliği, tür, sürüm, kaynak, kurulum durumu ve `requires`
  bilgisiyle listeler; GUI yoktur.
- `packages on` ve `packages off` her kaynak için çalışır: `on` eksik
  bağımlılıklarıyla birlikte kurar, `off` bağımlı varsa reddeder, ikisi de
  idempotenttir, `--dry-run` hiçbir şeyi değiştirmez, çalışan süreçler mevcut
  kapama sözleşmesiyle yönetilir; başarısız işlem kurulu durumu bozmaz.
- Aynı paket kimliği için kurulum/kaldırma sonrası `packages list`, eski Installer
  komutları (`install`, `update`, `uninstall`, bundle/local yolları) ve paket
  kaydı birbiriyle tutarlıdır; mevcut komutlar ve güvenlik davranışları regresyona
  uğramaz.
- `local-plugin` kaydı Station'dan olur ve Installer'da görünür: Installer `off`
  kurulu kopyayı kaldırır, kaynak kaydı/veri kalır; `on` kayıtlı klasörden
  yeniden kurar; kaynak yoksa anlaşılır hata verir.
- Suite release bundle'ları paket indeksi taşır: bireysel uygulama/plugin
  paketleri açılıp kapatılabilir; kalan paketler etkilenmez; eski bundles
  uyumluluğu dokümante edilir.
- Plugin paketleri tam yaşam döngüsüne sahiptir: `plugin.json` `requires` ve
  opsiyonel executable kuralları; suite kaynaklı plugin paketleri
  build/package/channel publish/update/suite release'ten geçer; kanal manifesti
  `plugins` bölümü eski istemcilerle uyumludur; birinci taraf native
  `plugin:pomodoro` `app:warp-pomodoro` bağımlılığı olmadan kurulur.
- Station'da Suite apps ve Plugins aktivasyonu paket kaydından beslenir; yeni
  bir Packages bölümü yoktur. Installer `on` aktivasyonu değiştirmez; kurulu
  olmayan paket aktive edilemez; Plugins'teki **Add plugin** kurulumu paket
  katmanı üzerinden yapar ve plugin'i etkinleştirir; **Remove** Installer'a
  taşınmıştır.
- Station çalışırken Installer'ın kurulum/kaldırması en geç paket kaydı
  yenilendiğinde yansır: yeni plugin satırı görünür/pasif kalır, kaldırılan
  aktif plugin'in süreci/rail'i/sayfası temizlenir; kullanıcı aktivasyon tercihi
  ve plugin verisi korunur.
- Pomodoro native `plugin:pomodoro` olarak kurulur (`requires` yok); generic
  native ekranı, `~/.warp/station/plugin-data/pomodoro/` verisi ve
  `enable_pomodoro` geçişi korunur; Suite apps'ta Pomodoro satırı yoktur.
- Her iki repoda test, fmt, clippy ve build kapıları geçer; yeni davranışların
  testleri vardır; kit ve engine sürüm satırları ile dokümanlar
  (`settings-schema.md`, delivery/README) günceldir; test sayısı azalmaz.

### 15. Out of Scope (Deferred)

- Warp Installer için yeni bir GUI, TUI veya web arayüzü; yeni birleşik Station
  **Packages** ekranı (aktivasyon mevcut bölümlerde kalır).
- Üçüncü taraf plugin mağazası, plugin arama/inceleme/başvuru akışı; plugin
  paketlerinin kendi kendine uzak bir registry'ye yayınlanması.
- Kullanılmayan bağımlılıkların otomatik temizlenmesi, cascade uninstall veya
  paket başına sürüm geri alma/pinleme kullanıcı arayüzü.
- Station'da aktivasyonun kurulumu tetiklemesi (etkinleştirme yalnızca kurulu
  paketler üzerinde çalışır).
- Installer ile Station arasında gerçek zamanlı IPC/push; yenileme dosya/paket
  kaydı okuma ile yapılır.
- Paket indeksi olmayan eski combined bundle'larda tekil paket aç/kapat (bu
  bundle'lar toplu davranışı korur).
- Uygulama kurulum kipleri arasında (combined bundle ↔ channel/local) paket
  düzeyinde serbest geçiş; mevcut kip kuralları korunur.
- Plugin'e ait ayarların Station'da düzenlenmesi veya diğer suite
  uygulamalarının kendi davranışlarının değiştirilmesi.
- Yeni platformlar, yeni arşiv biçimleri, paket imzalama/sandbox ekleme.

### 16. Open Questions

Bu delta 2026-12-26'da onaylandı; iki açık soru için önerilen varsayımlar kabul
edildi:

1. **Paket indeksi olmayan eski suite bundle'lar:** Toplu davranış korunur
   (yalnızca `uninstall --bundle`); tekil aç/kapat yalnızca paket indeksli yeni
   release'lerde olur. Eski kurulumlardan tekil paket çıkarımı yapılmaz.
2. **Üçüncü taraf plugin yayıncılığı:** Plugin paketleri suite kaynakları
   üzerinden (birinci taraf veya suite yapılandırmasına eklenmiş paketler)
   yayınlanır; Station'a yerel eklenen plugin klasörü Installer'da görünür ve
   açılıp kapatılabilir, ancak otomatik olarak kanala yayınlanmaz. Yerel bir
   plugin klasörünü doğrudan yayınlayan bir yayıncı akışı bu delta kapsamında
   değildir.
