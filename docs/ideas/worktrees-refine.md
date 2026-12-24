# Worktrees: Sakin Satır Listesi + Oluşturulma Tarihi

> idea-refine oturumu, 2026-12-25. Seçilen yön: **A · Sakin satır listesi**. Oluşturulma tarihi göreli (`created 2h ago`), tam tarih tooltip'te; klasörü silinmiş (`prunable`) satır `missing` çipi alır ve yalnız `Remove` kalır. Karşılaştırma: [`assets/worktrees-refine-options.png`](assets/worktrees-refine-options.png). Uygulanan alanın gerçek yakalaması: [`assets/worktrees-refine-result.png`](assets/worktrees-refine-result.png).

## Problem Cümlesi
Bir deponun bağlı checkout'larını (worktree) tek bakışta görürken her birinin yolu, durumu (değişiklik / ahead / behind / clean), ne zaman oluşturulduğu ve ona ne yapılabileceğini (Chat here / Open folder / Remove) sıkışmadan ve tekrar eden kart kutularına boğulmadan nasıl gösteririm?

## Önerilen Yön
Başlık sadeleşir: solda `Worktrees` + `N linked checkouts`, sağda iki çerçeveli düğme yerine sessiz ikon+etiket (`Refresh`, `Prune`). Altında tek bir liste yüzeyi (`panel`, `hairline` çerçeve, satırlar arasında `hairline`):

- **Sol:** 32 px'lik ikon karosu (`icon-worktree`, teal) ya da klasörü gitmiş satırda uyarı ikonu (amber).
- **Orta:** ilk satır branch adı + durum çipleri; ikinci satır mono yol + `·` + saat ikonuyla `created 2h ago`. Tarih yoksa (klasör yok / dosya sistemi doğuş zamanı tutmuyorsa) yalnız yol kalır.
- **Sağ:** aynı tablodan gelen sessiz fiiller: `Chat here` (sparkle, `accent_ink`), `Open folder` (folder, `text_dim`), `Remove` (trash, `DANGER`). Klasörü gitmiş satırda `Chat here` ve `Open folder` çizilmez; yalnız `Remove` kalır. Sağ tık menüsü de aynı filtreyi uygular.

Durum çipleri: `2 changed` (amber), `1↑` (ahead, yeşil), `2↓` (behind, mavi), hiçbiri yoksa `check clean` (yeşil), klasör yoksa `missing` (amber). Sıfır olan yön artık çip almaz (eski tek `1↑ 0↓` çipi yerine yalnız anlamlı yönler). Klavye imleci satırdaysa satır `raised()` alır ve solunda 2 px `accent` şeridi çıkar.

## Oluşturulma Tarihi — Veri Kaynağı
`git worktree list --porcelain` oluşturulma tarihi içermez. Tek güvenilir kaynak checkout klasörünün doğuş zamanı: `std::fs::metadata(path)?.created()` (Linux'ta `statx btime`; bu makinede btrfs ve tmpfs destekliyor). `WorktreeRow`'a iki alan eklendi:

- `created: Option<SystemTime>` — `worktree::rows` ve `worktree::listing` klasörün `created()` değerini koyar. Klasör yoksa ya da dosya sistemi doğuş zamanı vermiyorsa `None`; satırda tarih gösterilmez. `modified()` fallback'i bilerek yok: değiştirme zamanı "oluşturulma" değildir.
- `missing: bool` — kit'in zaten ayrıştırdığı `prunable` bayrağı. `missing` satırı `surface()` zeminine iner, yalnız `Remove` fiilini taşır; git'in `worktree remove` komutu klasörü gitmiş kayıt için de çalışır (denendi).

Gösterim: göreli zaman (`created 2h ago`, `rel_time::format`) ve hover tooltip'inde tam yerel tarih (`Created 2026-12-25 01:56`).

## Doğrulanacak Temel Varsayımlar
- [x] Klasör doğuş zamanı gerçek bir checkout'ta okunabiliyor ve `WorktreeRow.created`'a ulaşıyor. *Test:* `worktrees_probe::the_listing_reads_a_real_worktree` (destekleyen dosya sisteminde `created.is_some()`; klasör silinince `missing` + `created.is_none()`).
- [x] `created` yalnız klasör varken ve dosya sistemi destekliyorken gösterilir; klasörü gitmiş satırda tarih yoktur. *Test:* yukarıdaki probe + `the_list_shows_created_dates_and_hides_verbs_for_a_missing_checkout`.
- [x] `missing` satırda `Chat here` / `Open folder` çizilmez, sağ tık menüsünde de yoktur; `Remove` kalır. *Test:* aynı probe ve `a_missing_worktree_row_keeps_only_remove_in_its_menu`.
- [x] Tek liste yüzeyi ve hairline ayırıcılar dar panelde taşmaz; uzun yollar truncate olur, tarih `flex_shrink_0` kalır. *Test:* gerçek yakalama `assets/worktrees-refine-result.png`; probe'larda satır/eylem seçicileri.
- [x] Mevcut davranışlar korunur: Refresh/Prune komutları, sağ tık/klavye menüsü, boş/hata/yükleme durumları, kaldırma onayı. *Test:* `worktrees_probe` 20/20.

## MVP Kapsamı
- `crates/warp-station-core/src/model.rs`: `WorktreeRow.created` + `WorktreeRow.missing`.
- `crates/warp-station-core/src/worktree.rs`: klasör doğuş zamanı ve `prunable` eşlemesi; ucuz `listing` da aynı alanları taşır.
- `src/ui/worktrees.rs`: başlık sessiz eylemleri, tek liste yüzeyi, A satır düzeni, durum çipleri, göreli tarih + tooltip, `missing` davranışı, imleç şeridi, sağ tık menüsü filtresi.
- Probe'lar: mevcut `WorktreeRow` kurucuları yeni alanlarla güncellendi; çekirdek liste testi tarih/eksik klasör iddialarıyla genişledi; iki yeni UI probe'u eklendi; tarih/tooltip biçimi için birim testi.
- Kit'e dokunulmaz; yeni renk/tipografi/ikon eklenmez (`icon-worktree` zaten depoda).

## Yapılmayacaklar (ve Neden)
- `modified()` tarihini "oluşturulma" diye göstermek — yanlış bilgi olur; tarih yoksa satır sessiz kalır.
- Kartları korumak — seçilen A yönü tek yüzeyde satır listesi; B/C elendi.
- Klasörü gitmiş satırda Chat here/Open folder'ı devre dışı bırakıp göstermek — "çizilemeyen kontrol çizilmez" kuralı; yalnız Remove.
- `locked` durumunu eklemek — bu turun kapsamı dışında; kit veriyi zaten tutuyor, gerekirse sonraki dilim.
- Worktree oluşturma/silme akışını değiştirmek — kapsam yalnız liste tasarımı ve tarih gösterimi.
- Ana checkout'u listeye eklemek — liste bağlı checkout'lar içindir.

## Açık Sorular
- Çok eski worktree'de göreli tarih (`3w ago`) yerine tam tarih tercih edilir mi? Şimdilik `rel_time` + tooltip.
- `Prune` sessiz metin eylemi olarak kaldı; ileride `…` menüsüne alınması istenirse başlık daha da sadeleşir.

## Durum (uygulama günlüğü)
- **2026-12-25 — rafinasyon:** Mevcut kart ve üç prototip (A sakin satır listesi, B düzenli kart, C sütunlu defter) Gray paletle, üç örnek durumla (dirty + ahead, clean, missing) çizildi. Seçim: A + göreli tarih + `missing` çipi/geçersiz fiiller gizli. Görsel: `assets/worktrees-refine-options.png`.
- **2026-12-25 — veri:** `WorktreeRow`'a `created: Option<SystemTime>` ve `missing: bool` eklendi; `worktree::rows` / `worktree::listing` klasör doğuş zamanını ve kit'in `prunable` alanını eşler. `WorktreeRow` kuran store/probe'lar güncellendi; core lock sürüm satırı güncellendi.
- **2026-12-25 — arayüz:** `worktrees.rs` A düzenine geçti: sessiz `Refresh`/`Prune`, tek liste yüzeyi, ikon karosu, branch + anlamlı durum çipleri (`clean` dahil), yol + `created …` (tooltip tam tarih) / `folder not found`, sessiz etiketli fiiller, `missing` satırda yalnız `Remove`, filtreli sağ tık menüsü, imleç için accent şeridi. Kaldırma onayı ve boş/hata/yükleme durumları korundu.
- **2026-12-25 — probe'lar:** `worktrees_probe` 20/20 (yeni: tarih/missing görünürlüğü ve fiil filtreleri, eksik satır menüsü; genişletilmiş: gerçek worktree tarihi + silinmiş klasör); `ui::worktrees::tests` tarih/tooltip biçimi; core 398 test.
- **2026-12-25 — görsel doğrulama:** Demo deposu (feature/header-shelf dirty, fix/login-retry clean, ws-before missing) gizli çalışma alanında açıldı; `assets/worktrees-refine-result.png` gerçek pencere yakalaması. `fmt --check`, `clippy -D warnings`, uygulama 624 test ve core 398 test geçti.
- **2026-12-25 — not:** Çalışma ağacında önceden var olan `detail.rs` Worktrees sekme sayacı değişikliği, bu commit'teki sayaç testleriyle tutarlı kalsın diye commit'e dahil edildi. Başlıkla ilgisiz, hâlâ commit'siz duran ölçekli kontrol yüksekliği değişiklikleri (`overview.rs`, `family_shapes_probe.rs`, `split_probe.rs`) yerinde bırakıldı.
