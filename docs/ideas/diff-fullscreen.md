# Sekme İçi Diff Büyütme

> idea-refine oturumu, 2026-12-18. Kullanıcı kararları: tüm diff görünümleri; yalnızca aktif sekme içinde büyütme; uygulama title bar'ı, sekme çubuğu ve diff başlığı görünür kalır; seçili dosya/commit, scroll, find, wrap/unified-split ve katlanmış klasörler korunur; başlık ikonu + Esc ile çıkış; başka sekmeye veya repoya geçince otomatik küçülme; tercih oturumluk.

## Problem Cümlesi
Bir dosya/commit diff'ini incelerken bağlamdan kopmadan tek tıkla aktif sekmenin tüm alanını kullanabilmek ve geri döndüğünde seçili dosya/commit, scroll, find, katlamalar ve görünüm modu aynen yerinde olsun diye nasıl tasarlarız?

## Önerilen Yön

Büyütme yeni bir diff açmak değil, **aynı diff bileşeninin layout'unu değiştirmek** olmalıdır. View yeniden kurulmadığı için seçimler, scroll handle'ları, find state'i, katlamalar ve wrap/split ayarları kendiliğinden korunur; snapshot alıp geri yükleme gibi kırılgan bir mekanizmaya gerek kalmaz.

Diff çizen her yüzeyin başlığına `icon-window-full-screen` / `icon-window-full-screen-off` ikonu eklenir. Büyütüldüğünde yalnızca aynı sekmenin kardeş listeleri/rail'i ve commit başlığı gizlenir; uygulama title bar'ı, sekme çubuğu ve diff başlığı (yol, sayaçlar, arama, wrap/split, küçült ikonu) görünür kalır. Esc veya aynı ikon geri döndürür; başka sekmeye veya repoya geçince otomatik küçülür. Tercih oturumluktur, ayar dosyasına yazılmaz.

İkon erişilebilir adı `Expand diff` / `Restore diff` olarak değişir, tooltip taşır ve Esc sonrası odak ikona döner. İkon `diff_controls` içindeki wrap ve unified/split düğmelerinin yanında durur; `render_diff_with_scroll` çağıran ChangesView, GitHub PR, Azure PR, New PR ve stash sheet yüzeylerinin hepsi aynı davranışı paylaşır.

## Doğrulanacak Temel Varsayımlar

- [ ] **Layout bayrağı state'i korur.** Aynı entity ve handle'lar kullanıldığında seçim, scroll, find ve folds kaybolmaz. *Test:* büyüt → küçült sonrası seçili dosya/commit, scroll konumu, find terimi ve katlamaların aynı kaldığı ve ekstra patch isteği atılmadığı probe ile doğrulanır.
- [ ] **Sekme içi büyütme yeterli.** Kullanıcı yalnızca aktif sekmeyi seçti; OS tam ekranı veya title bar gizleme gerekmiyor. *Test:* History commit detayı, PR Files ve New PR Files üzerinde görsel kontrol.
- [ ] **İkon keşfedilebilir ve erişilebilir.** Diff başlığında mevcut ikonların yanında durur; erişilebilir adı ve tooltip'i durumu söyler, klavyeyle ulaşılabilir, Esc sonrası odak geri döner.
- [ ] **Esc çakışması çözülebilir.** Diff içi find açık veya alan odaklıyken Esc davranışı uygulama genelindeki Esc/Back davranışıyla çelişmemeli. *Öneri:* find açıkken ilk Esc find'ı kapatır, sonraki Esc büyütmeyi geri alır.
- [ ] **Gizlenen liste state'i kaybolmaz.** Rail/liste görünmezken scroll handle'ı ve katlama state'i korunur; küçültünce aynı konuma dönülür.

## MVP Kapsamı

- DiffView çizen tüm yüzeylere (Changes, History commit detayı, GitHub PR Files & Commits, Azure PR Files, New PR Files & Commits, Stash sheet) aynı expand/restore ikonu.
- Büyütüldüğünde kardeş listeleri, dosya rail'ini ve commit başlığını gizle; diff, aktif sekmenin gövdesini doldursun. Sekme çubuğu ve diff başlığı görünür kalsın.
- Seçili dosya/commit, scroll konumu, wrap/unified-split, find terimi ve açık find çubuğu, katlanmış klasörler aynen korunsun.
- Sekme veya repo değişiminde otomatik küçülme; tercih oturumluk kalsın (ayar eklenmesin).
- Klavye: ikona ulaşılabilir, Enter/Space ile aç-kapa, Esc ile çıkış, odak ikona geri döner.
- Probe: genişleme sonrası diff'in gerçekten tüm gövdeyi kapladığı, geri dönüşte seçim/scroll/find/fold'ların korunduğu, ikon ve Esc davranışı, sekme değişiminde otomatik sıfırlanma.

## Yapılmayacaklar (ve Neden)

- **OS pencere tam ekranı / title bar gizleme** — kullanıcı sekme içi büyütmeyi seçti; pencere yönetimi ek karmaşıklık yaratır.
- **Modal overlay içinde ikinci bir diff render etmek** — state ikizlenmesi ve scroll kaybı riski getirir.
- **Tercihi kalıcı ayara yazmak** — oturumluk otomatik küçülme yeterli.
- **Find çubuğu olmayan yüzeylere yeni find eklemek** — bu iş yalnızca mevcut durumu korur.
- **Büyütülmüşken yeni bir dosya/commit gezgini eklemek** — rail gizlenince gezinme için önce küçülüp seçim yapılır.
- **Diff kitinin görsel dilini değiştirmek** — davranış layout seviyesinde kalır; kitin çizim API'si değişmez.

## Açık Sorular

- Diff içi find açıkken Esc önce find'ı mı kapatsın (öneri), yoksa doğrudan büyütmeyi mi geri alsın?
- Stash sheet gibi sekme çubuğu olmayan yüzeylerde "aktif sekme" kuralı nasıl uygulanmalı: sheet rail'i gizlenip diff sheet alanını mı doldursun?
- Büyütme ikonu diff yokken/boşken de görünsün mü, yoksa yalnızca gerçek bir diff varken mi?

## Kararlar

- Kapsam tüm diff yüzeyleri; kullanıcı yalnızca aktif sekme içindeki büyütmeyi istedi, uygulama düzeni değişmeyecek.
- Büyütülmüşken sekme çubuğu + diff başlığı kalacak; dosya/commit listeleri, rail ve commit başlığı gizlenecek.
- Sekme veya repo değişince otomatik küçülme; tercih oturumluk.
- Giriş/çıkış başlık ikonu ve Esc ile olacak; kısayol chord'u bu dilimde eklenmeyecek.

## Uygulama (2026-12-18)

- `diff_controls::expand_toggle` ortak düğmesi eklendi: `icon-window-full-screen.svg` / `icon-window-full-screen-off.svg`, `Expand diff` / `Restore diff` erişilebilir adı, tooltip, `track_focus` ve Enter/Space ile aç-kapa. Diff başlığına, mevcut wrap ve unified/split düğmelerinin yanına yerleşti.
- Changes, History commit detayı, GitHub PR Files & Commits, Azure PR Files, New PR Files & Commits ve Stash sheet aynı `diff_expanded` layout bayrağını kullanıyor. Büyütülünce kardeş listeler/rail'ler, commit başlığı ve stash dosya bandı gizleniyor; diff aynı entity, handle ve state ile aktif alanı dolduruyor.
- Stash sheet'te sheet başlığı kalıyor; sheet rail'i ve detail dosya bandı gizleniyor. Esc büyütmeyi geri alıyor, sheet'i kapatmıyor.
- Esc önceliği: find alanı odaklıysa ilk Esc find'ı kapatır; değilse büyütülmüş diff'i geri alır. Sekme, repo veya stash açılış/kapanışı büyütmeyi otomatik sıfırlar.
- Probe'lar: `history_detail_probe`, `diff_find_probe`, `pull_diff_cache_probe`, `split_probe`, `azure_probe` ve `stash_sheet_probe`; seçim, katlama, find, genişlik, Esc, Enter ve sekme değişimi doğrulandı.
