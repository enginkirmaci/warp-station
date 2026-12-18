# Etiket Sözlüğü: Zengin ama Tutarlı AI Etiketleri

> idea-refine oturumu, 2026-12-18. Hedef: README'den zengin (5+) ama tutarlı repo etiketleri.
> Seçilen yön: A — temizle → bağlamla etiketle → onayla.
> Seçilen varyasyonlar: 1 (mevcut etiketleri ve bağlamı AI'ya ver), 4 (önce sözlüğü temizle),
> 6 (toplu etiketleme), 7 (onaylı öneri modu).
> Kararlar: tüm AI etiketleri onaya düşer (otomatik uygulama yok); `Tag with AI` repo'nun konu
> etiketlerini sıfırdan üretir ve onaylanınca mevcut kümeyi değiştirir; sözlük yarı açık —
> AI birden fazla yeni etiket önerebilir; hedef zengin (5+ spesifik) etiket.
> Elenenler: küratörlü başlangıç sözlüğü, global serbest etiket yöneticisi, yalnızca prompt
> sıkılaştırma, GitHub topics, aile etiketleri, tek çağrıda dev batch.

## Problem Cümlesi
AI'nın README'den ürettiği etiketler her repoda farklılaşıyor — 21 repoda 61 etiketin 51'i tekil —
ama kullanıcı hem zengin (5+ spesifik etiket) hem de filtrelenebilir/tutarlı bir küme istiyor.
Repo'nun adı, yolu, dili, mevcut etiketleri ve uygulamanın etiket sözlüğü AI'ya verilerek bu
denge nasıl kurulur; AI'nın önerdiği etiketler nasıl onayla repoya işlenir?

## Önerilen Yön
**Temizle → bağlamla etiketle → onayla.** Tek akış, dört parça:

1. **Sözlük temizliği (bir kerelik, onaylı).** Mevcut etiketler (kullanım sayısı ve hangi
   repolarda geçtiğiyle) ayrı, düzenlenebilir bir `tag-cleanup` prompt'uyla AI'ya gider.
   Model yalnızca gerçek eşanlamlıları/yakın tekrarları birleştirmeyi ve aynı kavram için tek
   ad seçmeyi önerir; spesifik etiketleri (`usb-kvm`, `haul-pilot`...) genel kelimelere
   indirgemez. Öneri `eski → yeni` + `sil` haritası olarak gösterilir; grup grup uygula/atla,
   sonra tüm repolara uygula. Geri alınabilir.

2. **Bağlamlı, sözlük-farkında tam üretim.** AI'ya repo adı, görünen yolu (`~/...`), dili ve
   türetilmiş etiketleri, o repo'nun mevcut etiketleri, kanonik etiket sözlüğü (kullanım
   sayılarıyla) ve README verilir. Model 5-8 etiket önerir; uygun olanları mevcut sözlükten
   seçer (`reuse`), gerektiğinde **birden fazla** yeni etiket önerebilir (`new`). Çıktı
   `{ "reuse": [...], "new": [...] }`; öneri her zaman tam kümedir, eski kümeye merge edilmez.

3. **Her AI etiketi onaya düşer.** `reuse` da `new` da repoya otomatik yazılmaz. Öneri, o repo
   için bekleyen öneri olarak saklanır (uygulama kapansa da kaybolmaz) ve Status kartında/öneri
   listesinde eski → yeni farkıyla gösterilir. Kullanıcı onaylarsa repo'nun **konu etiketleri**
   öneriyle değiştirilir; reddederse hiçbir şey değişmez. Tarama-türevi etiketler (dil,
   klasör/kök, platform) ve sistem etiketleri (`favorites`, `archived`) bu değişimin dışındadır.
   Yeni `new` etiketleri ancak onayla sözlüğe girer; sözlük böylece kullanıcının onayıyla
   büyür.

4. **`Tag with AI` ve toplu yeniden etiketleme baştan üretir.** Status kartındaki
   **Tag with AI** o repo için tam bir öneri üretir (mevcut AI etiketlerini baz almaz; bağlam
   olarak görür). "Tümünü yeniden etiketle" aynı şeyi tüm repolar için sırayla, aynı sözlük
   anlık görüntüsüyle yapar; tüm README'leri tek prompt'a sığdırmaz. Sonuçlar aynı onay akışına
   düşer; istenirse toplu onaylanabilir.

**Zorunlu destek.**

- **Önbellek ve öneri saklama:** `ai_tags.json` şu an yalnızca README hash'i tutuyor. Girdiye
  prompt şablonu hash'i ve sözlük hash'i eklenir; bekleyen öneri (tam küme) burada saklanır.
  Sözlük/prompt değişince eski öneri geçersiz sayılır; README değişince yeniden üretilir.
- **Sözleşme değişikliği:** "AI ekler, silmez" kuralı bu yönle değişir: onaylı tam küme,
  repo'nun konu etiketlerini değiştirir. Elle eklenen konu etiketleri de bu kümenin parçasıdır;
  onay ekranı hangi etiketlerin düşeceğini açıkça gösterir.

## Doğrulanacak Temel Varsayımlar
- [ ] Model, 50+ etiketlik sözlük ve yol/ad bağlamı verildiğinde doğru olanı seçiyor; ilgisiz
  etiketi zorla kullanmıyor, üst klasör adlarını (`developments`) etikete çevirmiyor.
  *Test:* `warp-pomodoro`, `warp-scribe`, `KwmSwitcher` için yeni prompt'la `reuse`/`new`
  kümelerini incele.
- [ ] Zenginlik ve tutarlılık birlikte yaşar: 5-8 spesifik etiket + paylaşılan sözlük.
  *Test:* 5-10 repoluk toplu denemede yeni etiket oranı ve paylaşılan etiket sayısı.
- [ ] Onay yükü katlanılabilir: her AI etiketi onay istese de toplu akış (repo repo veya
  hepsini onayla) bunu hızlandırıyor. *Test:* bir batch'te toplam öneri sayısı; 20 repo × 5-8
  etiket = 100-160 öneri → toplu onay/red gerekli mi?
- [ ] Temizlik haritası güvenli: model gerçek eşanlamlıları birleştirir, farklı kavramları
  ezmez. *Test:* mevcut 61 etiket üzerinde öneriyi çıkar, kullanıcı incelemesinde yanlış
  birleştirme oranı.
- [ ] Tam değiştirme güvenli: onay ekranı eski → yeni farkını (düşen etiketler dahil) net
  gösteriyor; elle eklenmiş bir etiket yanlışlıkla kaybolmuyor. *Test:* elle bir etiket ekle,
  Tag with AI önerisini incele, fark ekranını doğrula.
- [ ] Önbellek doğruluğu: prompt/sözlük değişince eski öneri kullanılmaz; README değişince
  yeni öneri gelir; bekleyen öneri uygulama yeniden başlayınca durur. *Test:* cache
  round-trip + sözlük değişimi.

## MVP Kapsamı
1. `tag-cleanup` prompt'u ve tek seferlik temizlik: öneri haritası, grup grup onaylama, tüm
   repolara uygulama (geri alınabilir).
2. `repo-tags` prompt'unun yeni girdileri: repo adı, görünen yol, dil/türetilmiş etiketler,
   repo'nun mevcut etiketleri, sözlük (kullanım sayılarıyla), README. Çıktı `{reuse, new}`;
   5-8 etiket; birden fazla yeni serbest.
3. Tüm AI etiketleri için onay: bekleyen öneri saklama, Status kartında eski → yeni farkı,
   onay/reddet. Onay, repo'nun konu etiketlerini tamamen değiştirir.
4. `Tag with AI` = tam küme önerisi; "Tümünü yeniden etiketle" = sıralı, paylaşılan sözlük
   anlık görüntüsüyle tam küme önerileri; toplu onay/red.
5. `ai_tags.json`: README hash'i + prompt hash'i + sözlük hash'i + bekleyen öneri.

**Sonraki dilim (MVP değil):** global serbest etiket yöneticisi (rename/merge/delete UI),
tek çağrıda sıfırdan sözlük üretimi, aile etiketleri, GitHub topics, hiyerarşik etiketler.

## Yapılmayanlar (ve Neden)
- **Etiket sayısını 2-3'e indirmek** — kullanıcı zengin (5+) etiket istiyor; sorun sayı değil,
  tutarlılık.
- **Küratörlü başlangıç sözlüğü / kapalı sözlük** — niş repoları genel kategorilere sıkıştırır;
  yarı açık + onaylı büyüme daha uygun.
- **Tüm README'leri tek çağrıya koyan dev batch** — bağlam/maliyet/kısmi hata riski; toplu =
  paylaşılan sözlükle sıralı çalıştırma.
- **GitHub topics** — 19 repodan yalnız 2'sinde topic var; şu an zayıf kaynak.
- **Global serbest etiket yöneticisi (MVP'de)** — temizlik haritası + onay birleştirme/silme
  ihtiyacını karşılıyor; tam yönetici sonraya.
- **AI etiketlerini otomatik uygulamak** — kullanıcı tüm AI etiketlerinde onay istiyor;
  arka plan yalnızca öneri üretir.
- **Repo adı önekinden aile etiketleri** — bağımsız, deterministik bir bonus; bu işin şartı
  değil.
- **Onaysız sözlük öğrenme** — 61 etiketli dağınıklığı tekrar üretir.

## Açık Sorular
- Onay ekranı nerede: Status kartı yeterli mi, global "Öneriler" listesi şart mı, ikisi mi?
- Toplu onay (bir batch'teki tüm önerileri tek tıkla onayla) olsun mu, yoksa repo repo mu?
- `Tag with AI` mevcut elle eklenen konu etiketlerini de tamamen değiştirir mi? (Yukarıdaki
  karar "evet" yönünde; onay ekranı düşenleri gösterir.)
- Temizlik haritasında olmayan eski etiketler korunacak mı, yoksa ilk toplu yeniden üretimde
  silinecek mi?
- Arka plan taraması (`auto_tag_with_ai` açıkken) bekleyen öneri üretmeye devam etsin mi,
  yoksa AI yalnızca `Tag with AI` ile mi çalışsın?
