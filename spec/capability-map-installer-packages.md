# Capability Map: Installer-Managed Packages (Apps + Plugins)

Durum: onaylandı (2026-12-26)

Amaç: Warp Installer'ı uygulama ve plugin paketlerinin kurulum/kaldırma otoritesi
yapmak; bu paketleri CLI'dan listeleyip açıp kapatmayı (kurulu/kurulu değil)
sağlamak; gerçek aktivasyonu mevcut Station bölümlerinde tutmak. Kapsam tüm paket
kaynaklarını içerir: kanal, suite release, yerel build'ler ve Station'a yerel
eklenen plugin'ler.

| Modül id | Sorumluluk | Bağımlı olduğu |
| --- | --- | --- |
| `installer-packages` | Birleşik paket kimliği/durumu (app + plugin), paket kaynakları (channel, suite release, local build, local plugin), CLI'da listeleme ve açma/kapama (= kur/kaldır), bağımlılık çözümü ve güvenlik kuralları, mevcut Installer durumlarıyla uyum, Station'ın okuyacağı kurulu-paket görünümü | — |
| `plugin-delivery` | Plugin'lerin birinci sınıf paket olması: paket formatı, app paketine bağımlılık, build/package, channel publish, suite release, update/install/uninstall ve sorumlu paket katmanına kayıt | `installer-packages` |
| `station-packages` | Station'da mevcut Suite apps ve Plugins bölümleriyle aktivasyon; kurulu paketleri paket kaydından okuma; Station'daki Add plugin akışının korunması ve paket katmanına bağlanması; runtime başlatma/durdurma; V1 plugin kurulum/kayıt modelinin bu delta ile uzlaştırılması | `installer-packages`, `plugin-delivery` |

## Bağımlılık yönü

`plugin-delivery` ve `station-packages` → `installer-packages`; `station-packages`
ayrıca `plugin-delivery` sözleşmesine bağlıdır. Döngü yoktur.

## Build sırası

`installer-packages` → `plugin-delivery` → `station-packages`

## Onaylanan temel varsayımlar

- Yüzey yalnızca `warp-installer` CLI'ıdır; yeni GUI yoktur. Installer'daki
  "aç/kapat" **bu makineye kur / kaldır** anlamına gelir; Station'daki aktivasyon
  ayrı bir adımdır.
- Paket kurulumu ve dosya durumu paket katmanına aittir. Station kurulu durumu
  okur; aktivasyon durumu Station'da kalır. Station'daki "Add plugin" UI'ı korunur,
  ancak kurulumu paylaşılan paket katmanı üzerinden yapar; böylece yerel plugin
  Installer tarafından görülür ve açılıp kapatılabilir.
- Kapsam beş kaynağı içerir: kanaldaki uygulamalar, kanaldaki plugin'ler, suite
  release paketleri, yerel build'li uygulamalar, Station'a yerel eklenen plugin'ler.
- Plugin paketleri tam yaşam döngüsüne sahiptir. Birinci taraf plugin paketi
  gereken uygulama paketine bağımlıdır (ör. `plugin:pomodoro` →
  `app:warp-pomodoro`); Installer bu bağımlılığı yönetir.
- Aktivasyon yeni bir bölüm değildir: uygulamalar Suite apps'ta, plugin'ler
  Plugins'te etkinleştirilir. Station'da aktivasyon yüzeyi olmayan uygulama
  paketleri yalnızca kurulu/kurulu değil paket olarak kalır.
- Mevcut V1 modülleri (`plugin-runtime`, `plugin-ui`, `plugin-settings`,
  `pomodoro-plugin`) korunur; bu delta özellikle kurulum/kayıt/aktivasyon
  sınırlarını değiştirir. `plugin-ui` büyük ölçüde aynı kalır.
- Mevcut Installer komutları ve kurulum kipleri (channel, bundle, local) için
  geriye dönük uyumluluk korunur; birleşik paket modeliyle ilişkileri spec'te
  ayrıntılandırılır.

## Delta spec

Bu haritanın spec'i: [SPEC-installer-packages.md](../SPEC-installer-packages.md)
(kök, mevcut [SPEC.md](../SPEC.md) için delta).
