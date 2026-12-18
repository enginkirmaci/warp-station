# Stash Apply Çakışmasını Görünür Kılmak

> idea-refine oturumu, 2026-12-18. Seçilen yön: **sessiz başarı yok + unmerged index
> kalıcı çakışma oturumu + anında çözücü.** Reddedilen: stash'ı gerçek merge'e çevirme.
> Karar: işlemsiz çakışma oturumunun sayfa başlığı **"Resolve conflicts"**, Changes
> rayı **"Conflicts"**; gerçek işlemde chip işlem adını (Merge/Rebase/...) korur.

## Problem Cümlesi
`git stash apply`/`pop` çakıştığında exit 1 ile döner ama `CONFLICT` ve
`Unmerged paths` listesini stdout'a yazar; stderr (rerere kapalıyken) boştur.
warp-station'ın `GitOutcome::from` yalnız stderr'i okuduğu ve store başarıyı
`error.is_none()` ile seçtiği için uygulama "Applied stash@{0}" başarı toast'ı
gösterir. Çakışma unmerged index'te durur; merge editörü/rail ise yalnız git'in
durdurduğu işlemlerde (MERGE_HEAD, rebase...) açıldığı için stash çakışması hiçbir
yerde görünmez. **How might we:** bir stash apply/pop çakışmasını temiz bir apply
sanılmasını imkânsız kılacak ve çakışan dosyaları git'in bıraktığı unmerged
index'ten çözülebilir kılacak şekilde görünür yapalım — git'in durdurulmuş işlem
varsayımına sahte bir işlem eklemeden?

## Önerilen Yön
İki değişmez ve tek yüzey:

1. **Sessiz başarı yok.** `GitOutcome` asla `ok:false, error:None` üretmez; hata
   özeti stdout+stderr'i birlikte okur (`CONFLICT` satırı buradan gelir). GitDone
   event'i `ok` taşır; store başarıyı `ok` üzerinden seçer. Başarısız bir stash
   apply/pop **her zaman** hata bildirimi üretir; `Applied` toast'ı ve stash
   sayacı değişimi asla olmaz.
2. **Unmerged index bir çakışma oturumudur.** `MergeSession`'ın işlemi
   `Option<MergeOperation>` olur (veya ayrı `ConflictSession`); oturum
   `operation.is_some() || !files.is_empty()` iken vardır. Böylece state `Clean`
   olsa da unmerged yollar çözücüye girer, uygulama yeniden açılınca sürer.
   Üç-yönlü/whole-file görünümler aynen kullanılır. Continue/Abort yalnız gerçek
   işlemde görünür; stash çakışmasında çözüm = dosyayı stage etmek, son dosya
   stage edilince oturum biter. Commit oluşmaz, stash entry listede kalır.
3. **Yüzey: kalıcı ray + anında açılış + dürüst toast.**
   - Changes'taki "Conflicts" rayı unmerged dosyaları iki kaynaktan da listeler
     (gerçek işlem ve clean-state çakışması); başlık kaynağı söyler.
   - Kullanıcının stash sheet'ten başlattığı apply/pop çakışmasında store o repo
     için çözücüyü anında açar (mevcut `merge_after` desenine benzer, ama
     response'un sahip olduğu klasörü hedefler).
   - Toast "stash@{0} uygulandı ama N dosyada çakışma var — f.txt; stash listede
     duruyor" der. "Çakışmaları aç" aksiyonu yalnız çözücü o an görünmüyorsa
     (kullanıcı başka repoya baktı, başka oturum açık) çıkar; kalıcı ray zaten
     ikinci kapıdır.
   - Uygulama içi apply/pop çakışmasında kaynak etiketi "Stash apply"
     (pop'ta "Stash pop") ve "stash@{0} hâlâ listede" ipucu bellekten gelir.
     Yeniden başlatmada etiket kaybolur; çakışma generic "Unmerged changes"
     olarak sürer.

## Doğrulanacak Temel Varsayımlar
- [ ] **Stash çakışması = Clean state + unmerged index + korunan stash.**
  *Test:* gerçek git deposunda metin çakışması, delete/modify, added/added,
  binary ve untracked dosya çakışması; devam eden merge/rebase yokken index'in
  unmerged olduğu ve `git stash list`'in değişmediği doğrulanır.
- [ ] **Mevcut çakışma okuyucusu stash biçimlerini karşılar.** *Test:*
  `session_with_cap` clean state'te `Some` döner; her biçim doğru `MergeFile`
  (Text / WholeFile + doğru `WholeFileReason`) üretir.
- [ ] **Unmerged bilgisi ucuz okunur.** *Test:* `read::probe` / `StatusProbe`
  alanı unmerged varlığını oturum yüklemeden taşır; workspace load'a dosya
  içeriği eklenmez.
- [ ] **Otomatik açılış doğru repoyu hedefler ve bağlam çalmaz.** *Test:* iki
  repolu store probe'u; apply sırasında seçili repo farklıysa yalnız toast/ray,
  seçiliyse editör açılır.
- [ ] **Son stage oturumu bitirir; commit yok, stash durur.** *Test:* probe ile
  son unmerged dosya stage edildiğinde oturum/ray kapanır, stash sayısı aynı
  kalır, HEAD değişmez.
- [ ] **Başka sessiz başarı yolu yok.** *Test:* tüm `GitOutcome` üreticileri ve
  `settle_git_action`/store kapıları taranır; `ok:false` her yolda okunur bir
  hata taşır.

## MVP Kapsamı
**İlk iniş:**
- Core: `GitOutcome` hata değişmezi + stdout/stderr özeti; stash apply/pop
  çakışmasının okunur hata metni; `MergeSession`/`session_with_cap`'in işlemsiz
  çakışmayı kabul etmesi; probe'da unmerged varlığı; birim/entegrasyon testleri.
- Store/bağlantı: `merge_ops` yerine işlem+çakışma durumu; probe uygulaması;
  başarısızlıkta `ok`'a göre dallanma; stash apply/pop çakışmasında otomatik
  açılış; kaynak etiketi ve çakışma toast metni; `GitDone`'a `ok` (gerekirse).
- UI: çözücü sayfasında `operation` opsiyonel; işlemsiz modda Continue/Abort
  gizli, başlık "Resolve conflicts", ipucu kaynağı gösterir; Changes rayı başlığı
  "Conflicts", clean-state çakışmalarını listeler; son stage'te sayfa kapanır.
- Test: core entegrasyon testi (gerçek git) + store/UI probe'u; çakışmada
  `Applied` toast'ı çıkmadığı, rayın ve çözücünün açıldığı kanıtlanır.

**Kapsam dışı:**
- Kaynak etiketinin diskte saklanması (`.git` marker'ı) — bellek yeterli.
- Stash çakışması için Abort/Undo veya `--continue` benzeri bir fiil.
- Çakışmayı önceden tahmin etme / dry-run.
- Otomatik stash drop veya conflict sonrası stash'i değiştirme.
- Her git fiili için ayrı çakışma UI'ı; ortak unmerged oturumu yeterli.

## Yapılmayanlar (ve Neden)
- **Stash'ı `git merge`e çevirmek** — MERGE_HEAD yaratıp mevcut editörü olduğu
  gibi kullanmak cazip; ama Continue bir merge commit'i üretir, geçmişi değiştirir
  ve `stash apply`'ın untracked/index/entry-kalır davranışıyla birebir aynı değil.
- **Stash çakışmasında Continue/Abort göstermek** — git'te karşılığı yok;
  yanıltıcı ve zararlı olur (Abort, ilgisiz değişiklikleri de silebilir).
- **Yalnız hata string'ini düzeltmek** — sessiz başarıyı öldürür ama kalıcı
  görünürlük ve çözücü hedefini karşılamaz; MVP'nin ilk adımı olarak kalır.
- **Kaynak etiketini kalıcı kılmak** — dışarıdan yapılan git işlemleriyle bayatlar;
  unmerged index zaten kalıcı olan gerçektir.
- **Çakışma sonrası stash'i otomatik düşürmek** — git zaten entry'yi koruyor;
  veri kaybı riski buna değmez.

## Açık Sorular
- "Çakışmaları aç" aksiyonu her toast'ta mı görünsün, yalnız çözücü kapalıyken mi?
  Öneri: yalnız kapalıyken.
- Yeniden başlatmada "Stash apply"/"Stash pop" etiketi kaybolması kabul mü?
  Öneri: evet; unmerged dosyalar ve stash entry'si zaten orada.
