# Capability Map: Tools Plugin'leri

Durum: onaylandı ve uygulandı (2026-12-27)
Delta spec: [SPEC-tools-plugins.md](../SPEC-tools-plugins.md)
Kapsam: Station'ın Tools bölümündeki beş yerleşik araç — Formatters, Clipboard
Password, NuGet Package Manager, SnapIt ve Keep Awake.

Amaç: Tools bölümündeki beş aracı Station sürecine yüklenen birinci taraf native
kütüphane plugin'lerine taşımak. Tools bölümü kalkmaz: etkin tool plugin'lerini
listeler ve sayfalarını kendi detay alanında çizer; araçlar ayrıca rail girişi
almaz. Davranışlar kayıpsız korunur; bunun için gereken host blok ve effect'leri
eklenir. Beş araç kurulumda (paketleri kurulu ve platform destekliyse) etkindir.

| Modül id | Sorumluluk | Bağımlı olduğu |
| --- | --- | --- |
| `tools-host` | Genel host yetenekleri: yeni native ekran blokları (metin/çok satırlı/gizli input, seçici, galeri, şema, günlük, satır-aksiyonları, sayfa başı aksiyonları, `toast` ve `hotkey` effect'leri), manifest `surface`/`platforms` alanları ve rezerve id'ler, tool plugin kimlikleri, Tools kabuğu (etkin tool plugin'lerini listeleme, seçili plugin sayfasını çizme, sayfa durumunu koruma), etkinleştirme varsayılanları ve eski ayarlardan tohumlama/fallback, Clipboard Password'un global Ctrl+Shift+V kaydı ve `--copy-clipboard-password` hızlı yolu için host arayüzü, Installer/suite paketleme girdileri | — |
| `formatters-plugin` | Formatters'ı `plugins/formatters` native plugin'ine taşıma: Base64 encode/decode, snake/Pascal dönüşümü, mod seçici, çok satırlı giriş, sonuç ve geçmiş davranışı | `tools-host` |
| `clipboard-password-plugin` | Clipboard Password'u `plugins/clipboard-password` native plugin'ine taşıma: maskeli giriş, kaydet/temizle (iki adımlı)/kopyala, şifreli saklama, kısayol aksiyonu, durum metinleri | `tools-host` |
| `nuget-local-plugin` | NuGet Package Manager'ı `plugins/nuget-local` native plugin'ine taşıma: klasör izleyici, paket kopyalama, global önbellek temizleme, kaynak kaydı, aktivite günlüğü ve yollar | `tools-host` |
| `snapit-plugin` | SnapIt kontrol sayfasını `plugins/snapit` native plugin'ine taşıma: layout okuma ve önizlemeler, motor başlat/durdur, sürüm satırı ve otomatik başlatma; snapping motoru `app:warp-snapit` paketi olarak kalır | `tools-host` |
| `keep-awake-plugin` | Keep Awake'i `plugins/keep-awake` native plugin'ine taşıma: Windows'ta sistemi/ekranı uyanık tutma, aç/kapa durumu ve kalıcılık | `tools-host` |
| `tools-cutover` | Eski yerleşik Tools sayfalarının, store/net servislerinin ve eski Settings satırlarının kaldırılması; Tools kabuğunun tool plugin'lerine bağlanması; test ve doküman geçişi | `tools-host`, beş plugin'in tamamı |

## Bağımlılık yönü

Beş plugin → `tools-host`; `tools-cutover` → `tools-host` ve beş plugin.
Modüller arasında döngü yoktur.

## Build sırası

`tools-host` → (`formatters-plugin` ∥ `clipboard-password-plugin` ∥
`nuget-local-plugin` ∥ `snapit-plugin` ∥ `keep-awake-plugin`) → `tools-cutover`

## Onaylanan temel varsayımlar

- Beş araç da Station sürecine yüklenen native kütüphane plugin'i olur
  (`library` + `abi_version: 1`); ayrı süreç veya kendi penceresi yoktur.
- Tools bölümü korunur ve etkin tool plugin'lerini listeler; plugin'ler rail'de
  ayrı giriş almaz. Her aracın Settings → Plugins satırı vardır.
- Davranışlar kayıpsız korunur: Formatters mod/geçmiş/kopyalama, Clipboard
  Password maskeli alan/iki adımlı temizleme/global kısayol, NuGet izleyici ve
  aktivite günlüğü, SnapIt layout önizlemeleri/başlat-durdur/sürüm, Keep Awake
  aç/kapa. Eksik host blok ve effect'leri eklenir.
- Beş araç, paketleri kurulu ve platform destekliyse kurulumda etkindir; mevcut
  ayar dosyasındaki eski anahtarlar etkinleştirme fallback'i ve ilk açılış
  tohumlaması olarak kullanılır; açık `plugins.enabled.<id>` her zaman kazanır.
- Native ABI sürümü 1 kalır; ekran blokları ve effect'ler geriye uyumlu yeni JSON
  sözlük girdileridir. Pomodoro ve süreç plugin'leri değişmez.
- SnapIt motoru ayrı `app:warp-snapit` uygulama paketi olarak kalır; SnapIt
  plugin'i ona `requires` ile bağlıdır. SnapIt ve Keep Awake yalnız Windows'ta
  kurulur/çalışır.
- Platform işlerini yapan kod plugin'in kendisinde kalır (trusted native
  kütüphane): NuGet'in `dotnet` çağrıları ve klasör izleyicisi, SnapIt motor
  sürecinin başlatılması/durdurulması, Keep Awake'in Windows çağrısı ve
  pano yazımı kendi plugin crate'lerindedir; böylece başarı/başarısızlık plugin'in
  ekranına doğru yansır. Host, UI bloklarını çizer, `toast` ve `hotkey`
  effect'lerini uygular, kısayolun sistem kaydını ve ping yolunu yönetir.
- Her plugin ayarı `~/.warp/station/plugin-data/<id>/settings.json` altında
  tutulur; eski Station ayarları ilk etkinleşmede host tarafından bir kez
  tohumlanır.
- Eski yerleşik sayfalar, Tools store/net servisleri ve eski Settings satırları
  kaldırılır; Station'ın Tools bölümü bir plugin kabuğu olur.

## V1 dışı (deferred)

- Notes, Agent, Flow ve Scribe'in plugin'e taşınması.
- Üçüncü taraf native plugin'ler, sandbox, izin listesi, imza ve yeni güvenlik
  onayı; Add plugin'in native manifest kabul etmesi.
- Tools plugin'leri için rail girişi veya ayrı pencere.
- Uzak plugin kataloğu, marketplace, otomatik güncelleme.
- Native ABI 2 veya yeni C sembolleri; süreç plugin protokolüne yeni blok/effect.
- Araçların yeni özelliklerle genişletilmesi (davranışlar korunur, kapsam
  genişlemez).
