# Eylem Önce: Tek Tablo, Üç Kapı

> idea-refine oturumu, 2026-12-17. Seçilen varyasyonlar: 1 (tek eylem kaydı), 2 (her satıra üç kapı), 3 (palet nesneleri bilir), 5 (önce yap, sonra geri al), 6 (ikonlar konuşur). Elenenler: 4 ("More…"), 7 (wand göstererek çalışsın), 8 (ipucu çubuğu).

## Problem Cümlesi
Günlük depo işlerini — repo açmak, branch/worktree çevirmek, değişikliği stage'leyip commit'lemek, PR/issue/pipeline ilerletmek — yeni ekran eklemeden, tek-iki adımda ve keşfedilebilir kılmak nasıl olur?

## Önerilen Yön
Seçilen beş fikir tek bir yöne çıkar: **eylem önce** bir iş tezgâhı.

1. **Omurga — tek eylem tablosu.** Her nesne türü (repo, branch, worktree, değişen dosya, PR/issue/pipeline satırı) fiillerini bir kez tanımlar: kimlik, etiket, etki cümlesi (canlı sayıyla: "src/ altındaki 3 dosyayı stage'le"), kısayol, ikon, etkinlik koşulu, geri alınabilirlik sınıfı. Dört yüzey aynı tablodan beslenir: hover şeridi + tooltip, sağ tık/klavye menüsü, komut paleti, kısayol sayfası. Fiil yüzey başına ayrı yazılmaz; tabloda yoksa yüzeyde de yoktur. Şekil `warpui-kit-core`'a küçük bir modül olarak girer, warp-station ilk tüketici olur.

2. **Erişim — üç kapı.** Sol tık seçer/açar; hover birincil fiilleri gösterir; sağ tık (veya Menu tuşu / Shift+F10) tam menüyü açar — "More…" olmadan, gruplu. İlk hedefler bugün sağ tığı olmayan yüzeyler: **worktree satırları, PR/issue/pipeline satırları, Changes dosya ağacı**. Ctrl P artık yalnızca pencere komutlarını değil nesneleri ve fiilleri de bilir ("worktree feature-x", "PR #412", "stage src/ui/session.rs"); satırlarda tuş kapakları ve son kullanılanlar var. Palet **yalnızca** store'un mevcut anlık görüntüsünü okur; gizli sekme taraması, ekstra fetch veya worktree probe'u tetiklemez.

3. **Güven.** Geri alınabilir fiiller tek tıkla yapar ve "Undo" toast'ı çıkarır; discard edilen içerik önce "az önce atılanlar" deposuna alınır. Geri alınamayanlar iki adımlı onayı korur; bu ayrım tablodaki sınıftan gelir. Birincil toolbar düğmeleri kısa etiket alır; icon-only kontrollerin tooltip'i fiil + etkiyi söyler; erişilebilir ad aynı tablodan gelir.

## Doğrulanacak Temel Varsayımlar
- [x] Tek tablo dört yüzeyi, her şeyi bilen bir nesneye dönüşmeden besleyebilir. *Test:* Worktree satırının tüm fiillerini tabloda tanımla, dört yüzeyi de yüzey-başına liste olmadan çiz. — worktree tablosu hover, sağ tık menüsü, palet ve kısayol sayfasını (chord yoksa satır yok) besliyor; `worktrees_probe` 17/17, `palette_probe` 12/12, `shortcuts` 7/7.
- [ ] "More…" olmadan menüler taranabilir kalır (nesne başına 3-6 fiil/grup). *Test:* dosya, worktree, PR için fiil sayısını çıkar, taslağı gözle.
- [x] Palet yalnızca anlık görüntü okur (30 sn'lik ucuz worktree listesi, yüklü PR/pipeline listeleri) ve büyük repoda hızlı kalır. *Test:* palet açılışında yeni yükleme istenmediğini doğrulayan probe. — `the_palette_knows_loaded_objects_and_their_verbs` palet açılışında net kanalının sessiz kaldığını doğruluyor.
- [x] Discard'ın Undo'su güvenli: tracked + untracked + kısmen staged içerik birebir geri gelir. *Test:* scratch repoda unit/probe. — `discarding_captures_and_undoes_the_working_tree_and_index` ve `undo_restores_a_staged_discard`; toast → `NetCommand::RestoreDiscard` akışı `discard_undo_probe`'da.
- [ ] Etiket ve tooltip en yoğun yüzeylere sığar (split diff, 34px dosya satırları) ve metni sıkıştırmaz. *Test:* headless probe / ekran görüntüsü.

## MVP Kapsamı
**İlk iniş:** eylem tablosu (ortak kit modülü) + Worktree satırları ve Changes dosya ağacı için sağ tık/klavye menüsü + icon-only düğmelerde etki söyleyen tooltip'ler + Commit / Stage-all / Discard-all gibi birincil düğmelerde görünür kısa etiket. Bu, en zor varsayımı (tablo yüzeyleri besliyor) kanıtlar ve dört akıştan ikisinde görünür rahatlama verir.

**Sonraki dilimler:** PR/issue/pipeline satır menüleri → palete nesneler + tuş kapakları → discard için do-then-undo → kısayol sayfasının tablodan üretilmesi.

## Yapılmayacaklar (ve Neden)
- 4 "kısa menü + More…" — reddedildi; menü tam ama gruplu kalmalı.
- 7 Wand'ın kendini göstermesi — şimdilik reddedildi; wand akışı olduğu gibi kalır.
- 8 Ortam ipucu çubuğu — reddedildi; yeni krom eklenmez.
- Hunk seviyesinde stage / yeni git yeteneği — bu katmanın işi değil, ayrı karar.
- Paletin arka planda veri çekmesi — 13/20 sn pipeline takibi, 15 dk tarama ve worktree probe'ları tetiklenmemeli.
- Diğer app'lere (notes, pomodoro, agent) hemen taşıma — şekil kit'te olgunlaşsın; migrasyon sonra.
- Onboarding turu / yeni ayar ekranı — çözüm kontrollerin kendisinde.

## Açık Sorular
- "Az önce atılanlar" nerede ve ne kadar süre tutulsun? (`~/.warp/station/…`, N öğe / 24 saat?)
- Palet sözdizimi: sadece nesne satırları mı, yoksa "stage `<path>`" gibi fiil+nesne yazımı da olsun mu?
- Menü gruplaması: nesne başına 3-6 fiil hedefi, alt menü yok — yeterli mi?
- Eylem tablosu ilk günden `warpui-kit-core`'da mı olsun (tek tüketici varken), yoksa station'da başlayıp ikinci tüketicide mi çıkarılsın?

## Uygulamada Verilen Kararlar (açık sorulara geçici yanıtlar)
- "Az önce atılanlar" şimdilik yalnızca bellekte, tek slot: her başarılı discard'ın yakalaması bir sonraki discard'a kadar toast'ın Undo'su için tutulur. Diske yazma, N öğe listesi veya uygulama yeniden açılınca geri alma henüz yok.
- Palet sözdizimi: yalnızca nesne satırları (`nesne · fiil`) ve boşlukla ayrılan tüm kelimeleri arayan filtre; ayrıca "stage `<path>`" gibi fiil-önce gramer yok (çok kelimeli arama bunu zaten karşılıyor).
- Eylem tablosu ilk günden `warpui-kit-core::actions`'ta; warp-station ilk tüketici. Chord taşıyan tablo satırları kısayol sayfasına otomatik yansıyor.

## Durum (uygulama günlüğü)
- **2026-12-17 — kit omurgası:** `warpui-kit-core::actions` eklendi (`ActionSpec`, `Tone`, `Reversibility`, `hint`/`tooltip`/`shortcut_row`/`menu_row`). Ortak menü satırı artık `enabled` durumunu da taşıyor; `list_nav` Menu tuşunu (`menu`) tanıyor.
- **Worktrees:** `WorktreeVerb` tablosu hem kart düğmelerini hem sağ tık menüsünü besliyor. Ok tuşları satır imleci kuruyor, `Shift+F10` / Menu tuşu imleç satırının menüsünü satırın kendi konumunda açıyor, Escape / dış tık kapatıyor. `worktrees_probe` 17/17.
- **Changes:** `ChangesVerb` tablosu dosya/klasör satır menüsünü, hover düğmelerinin etki tooltip'lerini ve bölüm başlığındaki Stage all / Unstage all / Discard all fiillerini besliyor. Başlık fiilleri artık hover beklemeden görünür; sütun 300 px ve üzerindeyken yazılı ("Stage all", "Discard all"), altında ikon-only + tooltip. `Shift+F10` imleç satırının menüsünü satırın konumunda açıyor. Discard menüde hâlâ iki aşamalı (undo-first dilimi onu tek tık + geri al'a çevirecek). `changes_probe` 17/17; `files_rail`, `split`, `commit_box`, `stash_sheet`, `list_keys` probe'ları geçti.
- **Kapılar (MVP):** `cargo test -p warpui-kit-core` (tüm probe'lar), `cargo clippy --all-targets -p warpui-kit-core -- -D warnings`, `cargo fmt -p warp-station --check`, `cargo clippy -p warp-station --all-targets -- -D warnings`, `cargo test -p warp-station` (tüm probe'lar) geçti; 0 hata.
- **PR / issue / pipeline satırları:** `ActivityVerb` ve `RunVerb` tabloları satır menülerini besliyor (Open, Open on GitHub/Azure DevOps, Copy link). Sağ tık menüsü satırı seçer (stacked panede listeyi korur), `Shift+F10` seçili satırın kartını satırın konumunda açar, Escape / dış tık kapatır. `activity_menu_probe` 2/2, `azure_probe::a_pipeline_row_opens_its_verb_card` geçti.
- **Palet:** Ctrl+P artık yüklü nesneleri ve fiillerini de biliyor: repolar (`RepoVerb` tablosu), seçili deponun branch'leri, oturmuş worktree listesi, yüklü PR/issue/pipeline satırları ve değişen dosyalar. Etiketler `nesne · fiil` biçiminde; satırlar fiil tablosundaki tuş kapağını gösteriyor. Filtre boşlukla ayrılan tüm kelimeleri arıyor ("stage src/ui/session.rs"). Yalnızca etkin, yıkıcı olmayan ve geri alınabilir fiiller listeleniyor (Destructive / Irreversible satırlar kendi yüzeylerinde kalıyor). Palet açılışı hiçbir ağ komutu üretmiyor; `palette_probe` 12/12 (yeni nesne testi, yüklü PR/worktree/branch satırlarını ve Stage'in `GitAction::Stage` gönderdiğini doğruluyor).
- **Undo:** Discard artık `Undoable`: dosya, klasör ve "Discard all" tek tıkla çalışıyor. `git` dokunmadan önce çalışma ağacı içeriği ve stage-0 index girdileri `capture_discard` ile yakalanıyor; başarılı discard'ın toast'ı "Undo" düğmesi taşıyor ve `restore_discard` tracked / untracked / kısmen staged içeriği (index blob sha'sıyla) geri koyuyor. Capture alınamazsa discard yine çalışır, Undo sunulmaz; başarısız discard yakalamayı bırakmaz. Core birim testleri (`discarding_captures_and_undoes_the_working_tree_and_index`, `undo_restores_a_staged_discard`) ve yeni `discard_undo_probe` (toast → Undo → `NetCommand::RestoreDiscard`) geçti. Worktree silme, stash drop gibi diğer fiiller kendi onaylarını koruyor.
- **Kısayol sayfası:** `shortcuts::groups` artık Repositories (Enter, Alt F, Alt A, Alt C) ve Changes (Space, O) satırlarını `RepoVerb::spec` / `ChangesVerb::spec` tablolarından `shortcut_row()` ile üretiyor; chordsuz fiiller sayfada görünmüyor. Yeni test `every_chord_bearing_table_row_appears_on_the_sheet` bu uyumu kilitliyor.
- **Sıradaki:** son kapılar (fmt/clippy/test, iki repo + core) ve diff gözden geçirmesi.
