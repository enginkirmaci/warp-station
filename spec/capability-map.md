# Capability Map: Station Plugin Desteği (V1)

Durum: onaylandı (2026-12-26); Pomodoro native plugin ve Tools plugin'leri
delta'ları ile kısmen değiştirildi (2026-12-27)

> **Superseded in part (Pomodoro / Tools):**
> [SPEC-pomodoro-native-plugin.md](../SPEC-pomodoro-native-plugin.md) ve
> [SPEC-tools-plugins.md](../SPEC-tools-plugins.md) delta'ları bu haritanın
> "plugin kodu Station sürecine yüklenmez", "Pomodoro kendi zengin sayfasını
> kullanır" ve "SnapIt Tools sayfasında kalır" varsayımlarını değiştirir:
> Pomodoro Station'a yüklenen native `plugin:pomodoro` olur; Formatters,
> Clipboard Password, NuGet Package Manager, SnapIt ve Keep Awake
> `surface: "tools"` native plugin'lerdir. Aşağıdaki ilgili maddeler bu
> delta'lara göre güncellenmiştir.

Amaç: Warp Station'a, kullanıcının sol rail'e ekleyip Ayarlar'dan yönettiği plugin
paketlerini getirmek; Pomodoro'yu ilk birinci taraf plugin olarak bu yapıya taşımak.

| Modül id | Sorumluluk | Bağımlı olduğu |
| --- | --- | --- |
| `plugin-runtime` | Paket sözleşmesi (`plugin.json` manifesti + komut/dinamik UI protokolü), yerel paketi Station'ın yönettiği klasöre kopyalayarak kurma, kayıt/etkinleştirme/devre dışı bırakma/kaldırma, tek-instance süreç yaşam döngüsü, ilk seçimde başlatma, birinci taraf katalog altyapısı | — |
| `plugin-ui` | En soldaki rail'de etkin plugin girişleri; plugin tanımından Station'ın izin verdiği host bileşenleriyle çizilen gömülü sayfa; yükleme/hata/durum ve “pencere olarak aç”; plugin devre dışı kalınca rail'den kalkma ve Repos'a dönme | `plugin-runtime` |
| `plugin-settings` | Ayarlar'da **Plugins** bölümü: birinci taraf katalog, yerel klasörden plugin ekleme (doğrula + kopyala), etkinleştir/devre dışı bırak, kaldır, eksik/bozuk paket hataları | `plugin-runtime` |
| `pomodoro-plugin` | Pomodoro'yu birinci taraf `plugin:pomodoro` native plugin'i olarak bağlama: eski rail girdisi ve Suite apps anahtarını plugin yönetimine taşıma; Station sürecine yüklenen kütüphane, generic native ekran ve `~/.warp/station/plugin-data/pomodoro/` verisi; ayrı uygulama ve "Open Pomodoro" yoktur (bkz. SPEC-pomodoro-native-plugin.md) | `plugin-runtime`, `plugin-ui`, `plugin-settings` |

## Bağımlılık yönü

`plugin-ui` ve `plugin-settings` → `plugin-runtime`; `pomodoro-plugin` → üçü.
Modüller arasında döngü yoktur.

## Build sırası

`plugin-runtime` → (`plugin-ui` ∥ `plugin-settings`) → `pomodoro-plugin`

## Onaylanan temel varsayımlar

- Süreç plugin'i kodu Station sürecine yüklenmez; ayrı bir OS süreci olarak
  çalışır. Birinci taraf native plugin'ler (`plugin:pomodoro` ve Tools
  plugin'leri) güvenilir paketlerden gelen kütüphaneler olarak Station sürecine
  yüklenir (bkz. SPEC-pomodoro-native-plugin.md, SPEC-tools-plugins.md).
- Yerel paket seçilen klasörden Station'ın yönettiği plugin klasörüne kopyalanır;
  kullanıcının kaynak klasörüne dokunulmaz. Devre dışı bırakma veya kaldırma
  plugin verisini silmez.
- Ek güvenlik onayı, izin listesi veya sandbox yoktur: kullanıcı eklediyse plugin
  kendi kullanıcı yetkileriyle çalışır.
- Her plugin'ten tek instance vardır. Katalogdan eklenen üçüncü taraf plugin ilk
  seçimde başlar; Pomodoro bugünkü pasif davranışını korur.
- Pomodoro, Station'a yüklenen native `plugin:pomodoro` olarak generic native
  ekran renderer'ıyla çizilir; ayrı zengin sayfa yoktur ve verisi
  `~/.warp/station/plugin-data/pomodoro/` altındadır (bkz.
  SPEC-pomodoro-native-plugin.md). Üçüncü taraf plugin sayfaları, Station'ın
  sahip olduğu host bileşenlerinden oluşan deklaratif bir arayüzle çizilir;
  plugin keyfi GPUI kodu veya HTML getirmez.
- Tools'taki beş araç (Formatters, Clipboard Password, NuGet Package Manager,
  SnapIt, Keep Awake) `surface: "tools"` native kütüphane plugin'leridir (bkz.
  SPEC-tools-plugins.md).

## V1 dışı (deferred)

- Uzak mağaza, URL'den kurulum, otomatik güncelleme.
- Aynı plugin'ten çoklu instance.
- Sandbox, izin listesi, imzalama veya ek güvenlik onayı.
- Plugin'in serbest UI kodu getirmesi; form alanları, grafikler, özel ikonlar ve
  repo listesinin tam etkileşimli hali gibi ek host bileşenleri (ihtiyaç oldukça
  ayrı delta spec ile eklenir).
