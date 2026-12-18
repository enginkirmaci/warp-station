# Bağlamı Takip Eden Uzak Bağlantılar (Open on GitHub / Azure DevOps)

> idea-refine oturumu, 2026-12-18. Seçilen yön: **A — tek buton bağlamı takip eder.** Öne çıkan varyasyonlar: 1 (tek kural, tek çekirdek), 2 (kayıt kendi linkini taşısın — sonradan kapsam dışı), 5 (git gerçeğinden çöz). Kayıt seviyesinde ek buton, hover önizlemesi veya hedef seçici menü yok. Ek: bağlama duyarlı kopya ikonu.

## Problem Cümlesi
warp-station'ın repo seviyesindeki **Open on GitHub / Open on Azure DevOps** butonu her zaman repo kökünü açıyor. Kullanıcı o an branch'te, seçili bir dosyada, History'de bir commit'te, bir PR'da, issue'da veya pipeline'da olabilir. **How might we:** aynı tek butonla, ek kontrol olmadan, kullanıcının o an baktığı kaydı açmasını nasıl sağlarız?

## Önerilen Yön
**Yön A — "Bulunduğum yer": tek buton, bağlamı takip eder.**

- Etiket değişmez: "Open on GitHub" / "Open on Azure DevOps". Kayıt seviyesinde ek buton, hover önizlemesi, chevron veya hedef seçici menü yok.
- **Tek kural dört repo seviyesi girişte:** detay başlığındaki linkler, repo ⋯ menüsü, liste satırı menüsü ve komut paleti. Hepsi aynı çözücüyü çağırır.
- **Hedef tıklama anında çözülür.** Bugün `RepoVerb::OpenGitHub(String)` URL'yi render anında donduruyor (`src/ui/overview.rs`, `src/ui/repos.rs`, `src/ui/window.rs`); verb hedef tanımını taşımalı, URL'yi tıklamada çözmeli.
- **Kopya aynı hedefi kopyalar.** "Open on …" linkinin yanındaki ikon-only kopya butonu, tıklama anında Open ile aynı çözücünün ürettiği URL'yi panoya yazar. Tooltip ve erişilebilir ad "Copy GitHub link" / "Copy Azure DevOps link"; toast "GitHub link copied" / "Azure DevOps link copied". Bağlam çözülemezse Open gibi repo kökünü kopyalar.
- **Tasarım — link grubu.** Başlık alt satırındaki her host linki küçük bir gruba dönüşür: `[↗ Open on GitHub | ⧉]`. Açma segmenti bugünkü metin linki (26 px, px 8, `icon-open-in-new.svg`). Kopya segmenti (24×24 sessiz kare buton, `rounded 4`, hover `raised()`, `icons/icon-copy.svg`) ve aradaki 1 px × 12 px hairline yalnız link grubunun hover'ında görünür (opacity 0 → 1); yer kaplayarak görünürken zıplamayı önler. Grup hover alanı gizli kopya segmentini de kapsar, böylece imleç linkten ikona geçerken ikon kaybolmaz. İki host varsa gruplar 8 px arayla durur; alt satırın sağ ucundaki `ml_auto` düzeni korunur. Yeni krom, başlık değişikliği veya dropdown yok.
- **Bağlam store'da tek yerde:** `detail_tab`, aktif branch (veya detached HEAD), Changes seçimi, History drill commit + seçili dosya, açık PR/Issue/Run. Seçili dosya ve drill commit bugün `ChangesView` içinde yerel (`src/ui/changes.rs`); store'a bildirilmeli veya taşınmalı. Sekme dışındaki eski `open_pull`/`open_issue`/`open_run` hedefi etkilememeli; repo değişince bağlam sıfırlanmalı.
- **URL üretimi `warp-station-core`'da saf fonksiyonlar** (gpui'siz, test edilebilir); mevcut `azure::remote_for` / `github_web_url_from_remote` desenine uyar.
- **Fallback:** bağlam çözülemezse repo kökü. Tıklamada ağ çağrısı yok.

### Hedef tablosu

| Bağlam | GitHub | Azure DevOps |
|---|---|---|
| Overview / Worktrees | repo kökü | repo kökü |
| Changes — dosya seçili, HEAD'de var | `/blob/{branch}/{path}` | `?path=/{path}&version=GB{branch}` |
| Changes — dosya seçili değil veya HEAD'de yok | `/tree/{branch}` | `?version=GB{branch}` |
| History listesi (drill yok) | `/commits/{branch}` | `/commits?version=GB{branch}` *(doğrulanacak)* |
| History — drill edilmiş commit | `/commit/{sha}` | `/commit/{sha}` |
| History — commit + seçili dosya | `/blob/{sha}/{path}` | `?path=/{path}&version=GC{sha}` *(doğrulanacak)* |
| PR açık | `open_pull.item.url` | `open_azure_pull.item.url` |
| Issue açık | `open_issue.item.url` | work item URL |
| Run açık | `open_run.run.url` | `run.url` |
| Listede kayıt yok | `/pulls`, `/issues`, `/actions` | `/pullrequests`; iş öğesi/pipeline listesi doğrulanacak, yoksa branch tree |
| Detached HEAD (branch yok, ek bağlam yok) | `/commit/{sha}` | `/commit/{sha}` |
| Branch yok / çözülemedi | repo kökü | repo kökü |

Seçili olmayan repo için palet/satır menüsü: o repo'nun bilinen branch'i (`/tree/{branch}`), yoksa repo kökü. Sekme/seçim bağlamı yalnız ekrandaki/seçili repo için geçerli.
Detached HEAD'de bir dosya seçiliyse `{branch}` yerine SHA kullanılır (`/blob/{sha}/{path}`).

## Doğrulanacak Temel Varsayımlar
- [ ] **"Buton = şu an baktığım kayıt" zihinsel modeli doğru.** *Test:* A'yı bir gün gerçek kullanımda dene; History'de commit mi repo mu beklediğini not et.
- [ ] **Bağlamı store'da tutmak stale state yaratmaz.** *Test:* repo değiştirme, sekme değiştirme, kalan `open_pull`/drill commit senaryoları; `changes_probe` benzeri probe.
- [ ] **Git gerçeği ağsız çözülebilir:** branch'in uzakta olup olmadığı yerel `refs/remotes/origin/*`'tan; GitHub Enterprise ve Azure'ın üç URL biçimi (`dev.azure.com`, `visualstudio.com`, custom). *Test:* birim testleri + gerçek URL kontrolleri.
- [ ] **Seçili dosyanın branch head'deki hali kullanıcıya yeter;** staged/untracked/yeni dosyada branch tree'ye düşmek doğru. *Test:* yeni dosya ve staged değişiklikle tıklama.
- [ ] **Azure `version=GB`/`GC`, `path` ve liste sayfaları gerçekten çalışıyor.** *Test:* üç URL biçiminde de tıklama; çalışmayan biçimde fallback.
- [ ] **Kaçış kapısı olmadan tek buton kabul edilebilir.** History'deyken repo kökünü isteme anı olacak mı? (GitHub'da branch sayfasından repo köküne tıklanabiliyor; bu yeterli mi?)
- [ ] **Kopya ikonu hover'da keşfedilebilir ve iki host yan yana karışmıyor.** *Test:* linkin üzerine gelince ikon görünüyor mu; imleci ikona taşıyınca kaybolmuyor mu; tooltip/a11y adı hedefi söylüyor mu?

## MVP Kapsamı
**İlk iniş:**
- Core hedef çözücü + GitHub/Azure URL kurucuları, birim testleri.
- Store bağlam anlık görüntüsü; `ChangesView` seçiminin store'a bağlanması; repo/sekme değişiminde sıfırlama.
- Başlık linkleri, ⋯ menüsü, palet ve liste satırı menüsü aynı kuralı kullanır.
- Başlıkta her host için kopya ikonu; Open ile aynı çözücüden beslenir; kopyalama toast'ı.
- Mevcut kopya fiilleri (`Copy GitHub URL` ⋯ menüsü/palet) tıklama anında çözülen hedefi kopyalar; ⋯ menüsüne `Copy Azure DevOps URL` eklenir.
- Tıklama anında çözümleme; başarısızlıkta repo kökü.
- Yukarıdaki tablonun kapsadığı Overview (kök) / Changes / History / PR / Issue / Pipeline bağlamları; Worktrees → repo kökü.
- Probe: bağlam geçişlerinde hedefin doğru olduğunu kanıtlayan testler.

**Kapsam dışı:**
- Kayıt seviyesinde "Open commit/file/branch" butonları.
- Hover önizlemesi, chevron, hedef seçici menü.
- PR/Issue/Pipeline satır menülerindeki mevcut linklerin değişmesi.
- Satır menüsüne/palete yeni kopya fiili eklemek (mevcut kopya fiilleri hedefi takip eder).
- Uygulama içi önizleme, tarayıcıdan deep link.
- Worktree/tag/label için özel hedefler.

## Yapılmayacaklar (ve Neden)
- **Kayıt seviyesi butonlar** — kullanıcı istemedi; tek buton akışı korunacak.
- **Chevron / hedef önizlemesi** — aynı sebep; sadelik keşfedilebilirliğe tercih edildi.
- **Kopya için ayrı dropdown / "Copy as…"** — tek ikon ve aynı hedef yeterli.
- **Kopya ikonunu her zaman görünür tutmak** — ikon hover'da görünür; başlık alt satırı sade kalır.
- **Satır menüsü/palete yeni kopya fiilleri** — bu turda ikon yalnız başlıkta; mevcut metin fiilleri hedefi takip eder.
- **Ağ üzerinden ref doğrulamak** — tıklamayı yavaşlatır, çevrimdışı bozar; yerel ref + fallback yeterli.
- **Uygulama içi tarayıcı** — webview/auth yükü; bu fikrin değerini test etmiyor.
- **Deep link (tarayıcı → warp-station)** — vizyon, MVP değil.

## Kararlar (2026-12-18 soru-cevap)
- **Overview ve Worktrees** → repo kökü. Bu iki sekmede branch'ten daha özel bir bağlam yok.
- **Changes'te seçili dosya** → HEAD ağacında varsa `/blob/{branch}/{path}`; untracked, yeni stage'lenmiş veya silinmişse branch tree'ye düşülür. Dosya seçili değilse branch tree.
- **History listesi** (commit'e girilmemiş) → aktif branch'in commit listesi. Drill edilmiş commit → commit sayfası; commit içinde seçili dosya → o commit'teki blob. *Uygulama notu:* History en yeni commit'i otomatik açıyor; bu "kullanıcı seçimi" sayılmıyor, dolayısıyla kullanıcı bir commit satırına basana kadar başlık linki branch'in commit listesine gider. Push edilmemiş (uzakta olmayan) commit'in sayfası yoktur: History bağlamı branch'in commit listesine, branch de yoksa repo köküne düşer.
- **PR / Issue / Pipeline** → açık kayıt varsa onun URL'si; yoksa sekmenin liste sayfası (Azure'da doğrulanan sayfa; güvenilir değilse branch tree).
- **Seçili olmayan repolar** (palet, liste satırı menüsü) → o repo'nun bilinen branch tree'si; yoksa repo kökü. Seçili repo tam bağlamı takip eder.
- **Kopyalama** → başlıkta Open linkinin yanında ikon-only kopya butonu (her host için ayrı); ikon ve ayırıcı yalnız link grubunun hover'ında görünür. Tıklama anında Open ile aynı çözücü hedefi kopyalar; fallback'te repo kökünü kopyalar. ⋯ menüsündeki `Copy GitHub URL` ve palette'teki karşılığı da aynı hedefi kopyalar; ⋯ menüsüne `Copy Azure DevOps URL` eklenir. Tooltip/a11y "Copy GitHub link" / "Copy Azure DevOps link"; toast "… link copied".

## Açık Sorular
- Azure DevOps (`dev.azure.com`, `visualstudio.com`, custom sunucu) üzerinde `version=GB`/`GC`, `/commits` ve proje `_workitems`/`_build` hub yolları canlı bir repoda doğrulanmalı; birim testleri bunları URL kalıbı olarak kapsıyor.
- Seçili olmayan repolarda `git_branch_name` ne kadar taze? (bayat branch adı URL'de 404'e yol açabilir)

## Durum (uygulama günlüğü)
- **2026-12-18 — çekirdek çözücü:** `warp-station-core::web` eklendi (`RemoteHost`, `WebTab`, `Checkout`, `WebFile`, `WebView`, `WebTarget`, `repo_url`/`build_url`). GitHub `/` koruyarak segment bazında encode eder; Azure `GB`/`GC` değerlerini tam percent-encode eder. `git::read::head_contains` HEAD ağacında dosya varlığını in-process git2 ile söyler. 12 `web::tests` birim testi + `head_contains` testi.
- **Bağlam:** Store `web_changes_file`, `web_history_commit`, `web_history_file` alanlarını ve `set_web_selection`i tutar. `ChangesView` her çizimde görünen seçimi raporlar; görünür listede olmayan seçim raporlanmaz. History'de otomatik açılan en yeni commit kullanıcı seçimi sayılmaz (`history_explicit`); kullanıcı satıra basınca commit bağlamı açılır. Repo değişiminde alanlar sıfırlanır.
- **Yüzeyler:** `ui::web_links` tıklama anında store'dan hedefi çözer. `RepoVerb` artık URL taşımaz (`CopyGitHubUrl`, `CopyAzureUrl`, `OpenGitHub`, `OpenAzure`). Başlık, ⋯ menüsü, liste satırı menüsü ve palet aynı çözücüyü kullanır. ⋯ menüsüne `Copy Azure DevOps URL` eklendi. Seçili olmayan repo kendi branch tree'sini açar; sekme/seçim bağlamı yalnız seçili repo için geçerlidir.
- **Başlık tasarımı:** Her host `[↗ Open on … | ⧉]` grubu; kopya ikonu ve hairline grup hover'ında görünür. Klavye odağı bu dilimde eklenmedi: mevcut başlık linkleri gibi tab sırasında değiller.
- **Kapılar:** `cargo test -p warp-station` (tüm probe'lar; `remote_links_probe` 3 yeni test), `cargo clippy -p warp-station --all-targets -- -D warnings`, `cargo clippy --manifest-path crates/warp-station-core/Cargo.toml --lib -- -D warnings`, core `--lib` testleri (307) geçti.
- **Push edilmemiş commit düzeltmesi:** History'de yerel (ahead) bir commit seçilince GitHub'da sayfası olmadığı için 404 açılıyordu. `ui::web_links` artık History commit'ini `store.unpushed` ile (o yoksa `git::read::commit_pushed`) doğrular; uzakta olmayan commit ve dosyası branch'in commit listesine, detached HEAD'de commit uzakta değilse repo köküne düşer. `remote_links_probe::a_history_commit_that_is_not_on_the_remote_falls_back` iki yönü de kapsar (uzak ref güncellenince blob'a döner).
