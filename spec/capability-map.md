# Capability Map: Station Plugin Desteği (V1)

Durum: onaylandı (2026-12-26)

Amaç: Warp Station'a, kullanıcının sol rail'e ekleyip Ayarlar'dan yönettiği plugin
paketlerini getirmek; Pomodoro'yu ilk birinci taraf plugin olarak bu yapıya taşımak.

| Modül id | Sorumluluk | Bağımlı olduğu |
| --- | --- | --- |
| `plugin-runtime` | Paket sözleşmesi (`plugin.json` manifesti + komut/dinamik UI protokolü), yerel paketi Station'ın yönettiği klasöre kopyalayarak kurma, kayıt/etkinleştirme/devre dışı bırakma/kaldırma, tek-instance süreç yaşam döngüsü, ilk seçimde başlatma, birinci taraf katalog altyapısı | — |
| `plugin-ui` | En soldaki rail'de etkin plugin girişleri; plugin tanımından Station'ın izin verdiği host bileşenleriyle çizilen gömülü sayfa; yükleme/hata/durum ve “pencere olarak aç”; plugin devre dışı kalınca rail'den kalkma ve Repos'a dönme | `plugin-runtime` |
| `plugin-settings` | Ayarlar'da **Plugins** bölümü: birinci taraf katalog, yerel klasörden plugin ekleme (doğrula + kopyala), etkinleştir/devre dışı bırak, kaldır, eksik/bozuk paket hataları | `plugin-runtime` |
| `pomodoro-plugin` | Pomodoro'yu birinci taraf plugin olarak bağlama: eski rail girdisi ve Suite apps anahtarını plugin yönetimine taşıma; mevcut zengin sayfa, pasif davranış, kapı ve veri yolu korunur; “Open Pomodoro” penceresi | `plugin-runtime`, `plugin-ui`, `plugin-settings` |

## Bağımlılık yönü

`plugin-ui` ve `plugin-settings` → `plugin-runtime`; `pomodoro-plugin` → üçü.
Modüller arasında döngü yoktur.

## Build sırası

`plugin-runtime` → (`plugin-ui` ∥ `plugin-settings`) → `pomodoro-plugin`

## Onaylanan temel varsayımlar

- Plugin kodu Station sürecine yüklenmez; ayrı bir OS süreci olarak çalışır.
- Yerel paket seçilen klasörden Station'ın yönettiği plugin klasörüne kopyalanır;
  kullanıcının kaynak klasörüne dokunulmaz. Devre dışı bırakma veya kaldırma
  plugin verisini silmez.
- Ek güvenlik onayı, izin listesi veya sandbox yoktur: kullanıcı eklediyse plugin
  kendi kullanıcı yetkileriyle çalışır.
- Her plugin'ten tek instance vardır. Katalogdan eklenen üçüncü taraf plugin ilk
  seçimde başlar; Pomodoro bugünkü pasif davranışını korur.
- Pomodoro bu sürümde kendi zengin sayfasını kullanır. Üçüncü taraf plugin
  sayfaları, Station'ın sahip olduğu host bileşenlerinden oluşan deklaratif bir
  arayüzle çizilir; plugin keyfi GPUI kodu veya HTML getirmez.
- SnapIt Tools sayfasında kalır; V1'de plugin'e taşınmaz.

## V1 dışı (deferred)

- Uzak mağaza, URL'den kurulum, otomatik güncelleme.
- Aynı plugin'ten çoklu instance.
- Sandbox, izin listesi, imzalama veya ek güvenlik onayı.
- Plugin'in serbest UI kodu getirmesi; form alanları, grafikler, özel ikonlar ve
  repo listesinin tam etkileşimli hali gibi ek host bileşenleri (ihtiyaç oldukça
  ayrı delta spec ile eklenir).
- SnapIt'ın plugin'e taşınması; Pomodoro'nun veri/ayar deposunun Station'a
  taşınması.
