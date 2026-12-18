# Akış Barı: Kaydırarak Sonraki Dosyaya Geçiş

> idea-refine oturumu, 2026-12-18. Hedef: kullanıcının kendi dosya-dosya inceleme akışı.
> "Sonraki fark" = rail sırasındaki sonraki değişen dosya. Seçilen: dengeli eşik + görünür
> "loading bar" + kısa duraklamayla iptal + n/p yedeği. Elenen: dwell'ı birincil tetik
> yapmak, lastik bant, hunk rayı, kesintisiz diff.

## Problem Cümlesi
Bir dosyanın diff'ini sonuna kadar okuyan kullanıcı, sonraki değişen dosyaya geçmek için
rail'e dönmek zorunda kalıyor. Aynı kaydırma hareketini sürdürerek (dibe dayanıp devam
ederek) bir sonraki dosyaya geçiş nasıl tasarlanır — hem keşfedilebilir, hem kazara
atlamaya kapalı, hem tüm diff yüzeylerinde aynı?

## Önerilen Yön
**Akış Barı.** Diff gövdesinin dibine dayanıldığında alt kenarda ince bir bar belirir;
yanında hedef dosyanın adı yazar ("Sonraki: src/ui/changes.rs"). Bar, gövde zaten
sonundayken gelen *ek* aşağı kaydırmayla dolar; dolum bittiğinde rail'deki sonraki dosya
seçilir ve yeni diff baştan başlar. Üst kenarda aynısı "Önceki" için vardır; ilk/son
dosyada o yön çalışmaz, sarma yoktur; tek dosyalık diff'te bar hiç çıkmaz.

Eşik ortadır: ~2–3 fare tekeri tıklaması ya da ~120–180 px'lik çark mesafesi (prototipte
kalibre edilir). Çark olayı ~200 ms susarsa ya da yukarı kaydırılırsa dolum iptal edilir
ve bar söner; yani momentum tek başına geçişi tamamlayamaz. Bu "niyetli devam" şartı,
trackpad savurmasının kazara dosya atlamasını engelleyen ana mekanizmadır. Bar dolarken
kullanıcı ne olacağını bilir; barın yükleme göstergesi gibi okunmaması için etiket ve
"kaydırmaya devam et" ipucu gerekir.

**Klavye yedeği.** Diff panosu odaktayken `n` / `p` aynı hedefe gider; arama alanı
odaktayken tuşlar alana gider (çakışırsa `]` / `[`). `n`/`p` erişilebilirlik ve
reduced-motion için göstergesiz yoldur; değerin çoğunu tek başına zaten verir.

**Mimari.** Kit yalnızca "kenarı geçen kaydırma" durumunu raporlar (yön, biriken mesafe,
sönme) ve bunu iki gövde için de yapar: sarımsız `ScrollHandle` ve sarımlı `ListState`.
GPUI'nin kaydırma işleyicisi olayı yaymayı kesmediği için sona dayanmış gövdeye gelen
çarkı app tarafında saran bir dinleyici görebilir; asıl eksik, sarımlı listenin
"sondayım" bilgisinin kitin içinde kalması — oraya küçük bir `at_end` kapısı yeter. Bar,
eşik/dolum/iptal durum makinesi ve hedef çözümlemesi app'te tek yerde durur
(`diff_controls` çevresi); her yüzey kendi sıralı dosya listesinden "sonraki/önceki"yi
verir. Dört çizim noktası: `changes.rs::render_diff_pane` (Changes, commit detayı,
stash), PR Files, PR Commits, Azure PR Files — altı yüzey.

**Gösterge dili.** İnce yatay bar (dolarken loading bar gibi), hareket yalnızca
transform/opacity; reduced motion'da bar animasyonsuz, basamaklı dolar, kelimeler ve
geçiş kalır; erişilebilir ad "Sonraki dosya: …". Yer: diff gövdesinin alt kenarında,
yatay kaydırma çubuğunun hemen üstünde (ya da gövdeye overlay).

## Doğrulanacak Temel Varsayımlar
- [ ] Momentum koruması tutuyor: trackpad ve fare tekeriyle hızlı savurma, orta eşik +
      ~200 ms duraklama iptaliyle dosya atlatmıyor. *Test:* Changes'ta prototip, iki
      cihazda tekrar tekrar savurma; yanlış tetik varsa tetik dwell'a çevrilir.
- [ ] Bar "kaydırmaya devam et" diye okunuyor, "yükleniyor" diye değil. *Test:* etiketi
      3–5 kişiye bir bakışta sor; karışıklık varsa kelimeli hap + aşağı ok.
- [ ] Kitte kenar-aşımı sarımlı gövdede de okunabiliyor: `ListState` için küçük bir kit
      kapısı yeter; mevcut tekerlek davranışı bozulmaz. *Test:* kit spike, iki gövde.
- [ ] `n`/`p` odakla çakışmıyor: arama alanı ve metin seçimi tuşları yutmuyor, diff
      panosu odaktayken dosya değiştiriyor. *Test:* probe; değilse `]`/`[`.
- [ ] Hedef sırası = rail'in çizdiği sıra (gruplu staged/unstaged sınırında da) ve hedef
      yama kabul edilebilir hızda yükleniyor. *Test:* her yüzeyde ilk/son/tek dosya,
      grup sınırı.

## MVP Kapsamı
**İlk iniş (Changes + iki komşusu):**
1. Kit: iki gövde için "kenar aşımı" durumu (yön, biriken mesafe, sönme) ve sarımlı
   liste için "sonda/başta" sorgusu + birim testleri.
2. App: `diff_controls` çevresinde ortak Akış Barı durum makinesi (eşik, duraklama
   iptali, yukarı iptali, tamamlanma) + bar çizimi; `changes.rs::render_diff_pane`'e
   bağlantı (Changes, commit detayı, stash aynı kodu kullanır); hedef rail'in sıralı
   listesinden; yeni diff baştan başlar.
3. `n`/`p` (diff odağı) ve kısayol sayfası kaydı.
4. Probe: durum makinesi (eşik/iptal/tamamlanma), hedef çözümlemesi (grup sınırı,
   ilk/son/tek dosya), barın görünürlüğü.

**Sonraki dilimler:** PR Files/Commits ve Azure PR Files bağlantıları; gerekirse
sonraki yamayı önceden ısıtma; kısa dosyalarda barın davranışı (aşağıdaki açık soru).

## Yapılmayacaklar (ve Neden)
- **Sonraki hunk'a atlama** — hedef "sonraki dosya" seçildi; hunk indeksi sarımlı/split
  gövdede ayrı iş ve başka bir zihinsel model.
- **Kesintisiz diff (dosyaları tek akışta birleştirme)** — dosya başına tembel yama ve
  "seçili dosya" modeliyle çatışır; ayrı bir mimari karar.
- **Hunk rayı / mini-map** — kesintisiz hareket değil, ayrı bir gezinme.
- **Lastik bant / aşağı çekme** — fare tekerinde doğal değil; ikinci bir jest kapsamı
  şişirir.
- **Dwell'ı birincil tetik yapmak** — "kaydırmayı sürdürme" hissini kaybettiriyor;
  yalnızca emniyet valfi.
- **Uçlarda sarma** — hangi dosyaya dönüleceği belirsiz, kaza riski.
- **Haptic/ses** — masaüstü ve aileye yabancı.
- **Yeni ayar/onboarding** — çözüm kontrolün kendisinde; gerekirse sonra "kapalı"
  anahtarı.

## Açık Sorular
- Eşik ve duraklama tam olarak ne? Trackpad ve fare için tek değer mi (ör. 3 tıklama /
  160 px, 200 ms)?
- Etiket tam yol mu, taban ad + dizin ipucu mu? Uzun adlarda nasıl kısalır?
- Bar tam nerede: gövde overlay'i mi, yatay çubuk footer'ının üstünde sabit şerit mi?
- Tuşlar `n`/`p` mi `]`/`[` mi? Kısayol sayfasında hangi grupta?
- Arama terimi açıkken sonraki dosyaya geçince terim korunup yeni dosyanın ilk
  eşleşmesine mi gidilir, temizlenir mi?
- Kaydırma gerektirmeyen kısa dosyalarda gövde "zaten sonda" sayılıp bar çalışsın mı?
  "No textual changes" gibi boş durumlarda hayır — onay ister.
- Geçerli dosya son (ilk) ise bar hiç görünmesin mi, yoksa "Son dosya" deyip sönsün mü?

## Uygulama Notları (2026-12-18)
İlk iniş ve yüzey bağlantıları tamamlandı; kullanıcı geri bildirimiyle iki nokta değişti:

- **200 ms duraklama iptali kaldırıldı.** Yarım dolan bar duraklamada doluluğunu korur;
  yalnızca ters yöne kaydırma (ya da kenardan ayrılma) sıfırlar. Momentum koruması
  eşiğin önündeki **80 ms dinlenme** (kenara dayandıktan sonra sonraki itme sayılmadan
  önce) ile sağlanır; sürekli savurma barı hiç başlatmaz.
- **Eşik 9 satır = 3 fare tekeri tıklaması.** Wayland ve X11 bir tıklamayı 3 satır
  olarak gönderir; eşik pencerenin satır yüksekliğiyle px'e çevrilir (ör. 26 px'te
  234 px), böylece yazı boyutundan bağımsız üç tıklama gerekir. Bar yönüne göre
  gövdenin alt (Sonraki) ya da üst (Önceki) kenarında; ilk/son dosyada o yönde bar
  yok. `n`/`p` odaktaki diff gövdesinde aynı adımı atar.
- **Yön farkındalığı:** bir sonraki dosyaya geçiş onun **başından** (üstten), önceki
  dosyaya dönüş onun **sonundan** (alttan) devam eder; `n`/`p` de aynı kuralı izler.
  Hedef dosyanın yaması henüz yüklenmediyse iniş, gövde geldiğinde uygulanır; sarımlı
  gövdede liste `scroll_wrapped_to_end` ile sona konumlanır.
- **Changes listesinde `Space`:** dosya satırında staged/unstaged yapar ve imleci
  (ve diff'i) görünür listedeki bir sonraki dosyaya taşır; klasör satırında alt ağacı
  çevirir ve alt ağacın dışındaki ilk dosyaya geçer. Liste sonunda imleç, yeni
  bölümüne taşınan satırı izler.
