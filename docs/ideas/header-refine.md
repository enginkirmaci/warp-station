# Depo Başlığı: Kimlik + Branch Rafı

> idea-refine oturumu, 2026-12-24. Seçilen yön: **B · Branch rafı**. Fetch/Push/Sync/Stash başlıkta kalır (her sekmede), istatistik satırı kalkar, fiil görünürlük kuralları değişmez. "Create PR / View PR #" Stash'ten sonra başlıkta kalır. Mockup karşılaştırması: [`assets/header-refine-options.png`](assets/header-refine-options.png). Uygulanan başlığın gerçek yakalaması: [`assets/header-refine-result.png`](assets/header-refine-result.png).

## Problem Cümlesi
Bir deponun başlığında nerede olduğumu (depo + branch) ve o branch için ne yapabileceğimi (Fetch/Pull/Push/Publish/Sync/Stash) tek bakışta görürken, daralan panelde sıkışmadan ve sekmelerin işini bozmadan bunu nasıl düzenlerim?

## Önerilen Yön
Başlık üç sakin banda ayrılır:

1. **Kimlik satırı:** yıldız, depo adı (tıklayınca kopyalar), esnek boşluk, "Open in VS Code" bölünmüş düğmesi ve `…` depo menüsü. Depo kimliği her sekmede aynı kalır.
2. **Branch rafı:** solda branch seçici (mevcut `FilteredPicker`: arama, klavye, sağ tık menüsü), hemen yanında git fiilleri, sonra "Create PR / View PR #" kısayolu, sağ uçta "Open on GitHub" / "Open on Azure DevOps". Fiiller sadece yapılabildiğinde görünür (bugünkü kural); çalışan fiil spinner, biten fiil onay, Push/Pull sayısı rozet olur.
3. **Sekme şeridi:** Overview, Changes, History, Worktrees, Pull requests, Issues, Pipelines. Sayılar yalnızca kendi sekmelerinde kalır.

Başlıktaki istatistik/meta satırı kalkar: değişiklik sayısı Changes sekmesinde, ahead/behind Push/Pull fiilinde, PR/issue sayıları kendi sekmelerinde, clean/checking durumu Overview Status kartında ve Changes gövdesinde yaşar. Branch rafı tüm sekmelerde görünür; böylece git fiilleri Changes sekmesinin gövdesine gömülü olmaktan çıkar ve akış şeridinin altında kendi sahibi olur.

Görsel dil: fiiller çerçevesiz, ikon + kelime (14/500), hover'da `raised()`; branch seçici tek `well()` çipi ve hemen yanında sakin kopya glifi; sağda yalnız "Open in VS Code" (Overview'da dolu, diğer sekmelerde sakin) ve `…` çerçeveli kalır. Dar panelde (< 900 px) branch seçici 160 px'e iner, fiil kelimeleri ikona düşer (< 760 px), sayı/tooltip/erişilebilir ad kalır.

## Doğrulanacak Temel Varsayımlar
- [x] Sayılar eyleminin yanına dağılınca bilgi kaybı olmaz: Changes sayısı sekmede, ahead/behind fiilde, PR/issue kendi sekmesinde, clean/checking Changes gövdesi + Overview Status kartında. *Test:* eski meta satırı kaldırıldı; `changes_probe`, `repos_probe`, `split_probe` ve yeni `head_toolbar_probe` geçer.
- [x] Branch rafı 860 px'lik yığılmış panelde etiketlerle sığar; daha darında fiil kelimeleri ikona düşer. *Test:* `head_toolbar_probe::the_shelf_compacts_on_a_stacked_pane` geniş panede kelimeyi, 1000 px pencerede ikonu ve daralan seçiciyi doğruluyor.
- [x] Branch seçici, popup'ı ve sağ tık branch menüsü her sekmeden çalışır. *Test:* `head_toolbar_probe::the_branch_picker_and_row_menu_work_from_another_tab` (Overview'da açma, reflow etmeme, sağ tık menüsü ve kapanış).
- [x] Başka sekmeden Stash'e basmak Changes'e geçip sheet'i açar; sheet'in kapanış davranışı değişmez. *Test:* `head_toolbar_probe::stash_from_another_tab_opens_changes_and_the_sheet`; `stash_sheet_probe` 17/17.
- [x] Başlığa taşınan fiiller listelerin klavye/focus sahipliğini bozmaz. *Test:* `list_keys_probe`, `focus_cue_probe`, tüm app suite'i (619 test) geçer.

## MVP Kapsamı
- `detail.rs` / `overview.rs`: başlık üç banda ayrılır; `sub` istatistik satırı kaldırılır; "Open on GitHub" rafın sağına taşınır; başlık tıklama/kopyalama seçicileri korunur.
- `changes.rs`: branch seçici + popup'ı + fiil satırı + PR kısayolu başlığa verilir; Changes gövdesindeki toolbar ve üst çizgisi kalkar; branch sağ tık menüsü detay düzeyinde çizilir; Stash tıklaması gerekirse Changes'e geçer.
- Probe'lar: `split_probe` başlık geometrisi/kopyası, yeni `head_toolbar_probe` (her sekmede fiiller ve raf sırası, Stash'in başka sekmeden açılması, başka sekmede picker/sağ tık menüsü, dar panelde kompaktlaşma).
- Kit'e dokunulmaz; yeni renk/tip/ikon eklenmez.

## Yapılmayacaklar (ve Neden)
- Fiilleri tek "Git" menüsüne toplamak — fiil görünürlüğü ve tek tık davranışı korunacak.
- Fiilleri Changes'a geri gömmek — onaylanan yön rafın başlıkta kalması.
- Flow strip'i değiştirmek — başlığın üstünde kalır; PR kısayolu ikinci kez başlıkta da kullanıcı isteğiyle kalır.
- Yeni bir branch picker veya branch oluşturma formu — mevcut `FilteredPicker` olduğu gibi taşınır.
- "Open in VS Code"un doluluk kuralını değiştirmek — yalnız Overview'da dolu, diğer sekmelerde sakin.
- İstatistikleri repo listesi satırlarından kaldırmak — yalnız detay başlığındaki satır kalkar.

## Açık Sorular
- Başka sekmeden Stash: Changes'e geçmek doğal mı, yoksa sheet sekmenin üstünde mi açılmalı? (İlk uygulama: Changes'e geçer; `open_stash_sheet` önce `sync_repo_reset` çağırır, böylece hiç çizilmemiş Changes gövdesi sheet'i sıfırlamaz.)
- PR kısayolu ile flow strip aynı eylemi iki yerde gösteriyor; ileride flow strip'e bırakılabilir.
- Fiil kelimelerinin ikona düştüğü eşik (şimdilik 760 px) yığılmış panelde doğrulanmalı.

## Durum (uygulama günlüğü)
- **2026-12-24 — rafinasyon:** Mockup'taki tek satırlık başlık (branch + fiiller aynı satırda) 1280 ve 860 px panede yeniden çizildi; A (sakin tek satır), B (branch rafı) ve C (bağlam solda, eylem sağda) yönleri karşılaştırıldı. Seçim: B. PR kısayolu Stash'ten sonra başlıkta.
- **2026-12-24 — uygulama (B):** `detail.rs` başlığı üç banda ayırdı: kimlik satırı (`overview::header`; yıldız, ad, launcher, `…`), branch rafı (seçici + kopya + fiiller + PR kısayolu + sağ uçta GitHub/Azure bağlantıları), sekme şeridi. `sub` istatistik satırı kalktı; `stats_without_branch` silindi. `changes.rs` branch seçiciyi/popup'ı `branch_picker_element` ve fiilleri `git_verbs_element` olarak başlığa verir; Changes gövdesindeki toolbar kalktı; branch sağ tık menüsü `render_branch_menu` ile detay köküne taşındı. Fiil görünürlük/rozet/spinner/landed/Publish/PR kuralları aynen korunur. Fiiller çerçevesiz `head_verb_button` oldu; genişlik < 900 px'de branch seçici 160 px'e, < 760 px'de fiil kelimeleri ikona iner (sayı, tooltip, erişilebilir ad kalır). Başka sekmeden Stash, Changes'i seçip sheet'i açar; `open_stash_sheet` önce `sync_repo_reset` ile view'i o depoya oturtur.
- **2026-12-24 — probe'lar:** `tests/head_toolbar_probe.rs` (4 test) eklendi; `split_probe::the_header_and_details_copy_on_click` yeni satır geometrisine göre güncellendi; eski seçiciler (`rail-*`, `branch-button`, `insp-branch-copy`, `detail-open-*`) korundu.
- **2026-12-24 — görsel doğrulama:** Uygulama geliştirme ikilisiyle gizli çalışma alanında (97) açıldı, `warp-flow` / Changes başlığı yakalandı (`assets/header-refine-result.png`): kimlik satırı, branch rafı ve sekme şeridi mockup B ile aynı düzende. Kopya glifi rafın boşluğunu doldurup keşfedilebilir kalsın diye hep görünür yapıldı; sağda Push/Pull sayısı, sekmelerde değişiklik sayısı doğrulandı.
- **2026-12-24 — host markaları:** Rafların sağ ucundaki "Open on GitHub" / "Open on Azure DevOps" metin bağlantıları, kendi markalarına dönüştü: GitHub ve Azure DevOps ikonları, en sağa dayalı; erişilebilir ad ve tooltip ("Open on GitHub") aynı kaldı. Kopya glifi hover'da ikonun solunda belirir; ikonlar `currentColor` ile tintlenir. Gerçek yakalama (`assets/header-refine-result.png`) güncellendi.
- **2026-12-24 — kapılar:** `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked -p warp-station` (tüm probe'lar), `python3 scripts/version.py check` geçti; kit'e dokunulmadı, `warp-station-core` değişmedi.
