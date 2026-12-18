# Etiket Sözlüğü: Zengin ama Tutarlı AI Etiketleri

> idea-refine oturumu, 2026-12-18. Hedef: README'den zengin (5+) ama tutarlı repo etiketleri.
> Seçilen yön: A — temizle → bağlamla etiketle → onayla.
> Seçilen varyasyonlar: 1 (mevcut etiketleri ve bağlamı AI'ya ver), 4 (önce sözlüğü temizle),
> 6 (toplu etiketleme), 7 (onaylı öneri modu).
> Kararlar: tüm AI etiketleri onaya düşer (otomatik uygulama yok); `Tag with AI` repo'nun konu
> etiketlerini sıfırdan üretir ve onaylanınca mevcut kümeyi değiştirir; sözlük yarı açık —
> AI birden fazla yeni etiket önerebilir; hedef zengin (5+ spesifik) etiket.
> Tetikleyici kuralı: etiket ekleme yalnızca repo ilk kez eklenirken (tarama türevleri +
> `auto_tag_with_ai` açıksa AI önerisi) ve kullanıcının Overview'deki elle ekleme / `Tag with
> AI` aksiyonu (ve açık toplu yeniden etiketleme) ile olur; arka plan taraması mevcut
> repoların etiketlerine dokunmaz.
> Elenenler: küratörlü başlangıç sözlüğü, global serbest etiket yöneticisi, yalnızca prompt
> sıkılaştırma, GitHub topics, aile etiketleri.
> Revizyon (2026-12-18): toplu yeniden etiketleme artık **tek çağrıda** tüm repoları gören bir
> batch'tir. README içerikleri prompt'a gömülmez; warp-agent'a README yolları verilir ve agent
> dosyaları kendisi okur.

## Problem Cümlesi
AI'nın README'den ürettiği etiketler her repoda farklılaşıyor — 21 repoda 61 etiketin 51'i tekil —
ama kullanıcı hem zengin (5+ spesifik etiket) hem de filtrelenebilir/tutarlı bir küme istiyor.
Repo'nun adı, yolu, dili, mevcut etiketleri ve uygulamanın etiket sözlüğü AI'ya verilerek bu
denge nasıl kurulur; AI'nın önerdiği etiketler nasıl onayla repoya işlenir?

## Önerilen Yön
**Temizle → bağlamla etiketle → onayla.** Tek akış, dört parça:

**Tetikleyiciler.** Etiket ekleme yalnızca iki anda olur: (a) bir repo listeye ilk kez
girerken (tarama türevi etiketler + `auto_tag_with_ai` açıksa AI önerisi) ve (b) kullanıcının
Overview'deki elle ekleme / `Tag with AI` aksiyonu (ve açık "Tümünü yeniden etiketle"
aksiyonu). Arka plan taraması, otomatik yenileme veya ayar değişimi mevcut repoların
etiketlerini eklemez, retag etmez, silmez.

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

4. **`Tag with AI` baştan üretir; toplu yeniden etiketleme tek çağrıdır.** Status kartındaki
   **Tag with AI** o repo için tam bir öneri üretir (mevcut AI etiketlerini baz almaz; bağlam
   olarak görür). "Tümünü yeniden etiketle" tüm repoları **tek prompt'ta** listeler: kısa id,
   ad, klasör yolu, README yolu ve türetilmiş/mevcut etiketler; README içeriği gömülmez. Agent
   README'leri yollardan kendisi okur ve tek JSON'da önce ortak `vocabulary`, sonra her repo
   için etiketleri (`repos`) döndürür. Sonuçların tamamı tek seferde onay tablosuna düşer;
   ayrıntı aşağıdaki "Tek Çağrıda Ortak Etiketleme" bölümünde. AI yalnızca yeni repo eklenirken
   ve bu iki elle tetiklemede çalışır.

**Zorunlu destek.**

- **Önbellek ve öneri saklama:** `ai_tags.json` şu an yalnızca README hash'i tutuyor. Girdiye
  prompt şablonu hash'i ve sözlük hash'i eklenir; bekleyen öneri (tam küme) burada saklanır.
  Sözlük/prompt değişince eski öneri geçersiz sayılır; yeni öneri bir sonraki açık
  tetiklemede (yeni repo, `Tag with AI`, toplu) üretilir.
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
- [ ] warp-agent'ın General workspace'i, arka planda verilen mutlak README yollarını **interaktif
  izin beklemeden** okuyabiliyor. *Test:* iki repoluk path-list prompt'u; harness izin olaylarını
  ve koşunun tamamlanmasını izle.
- [ ] 22 repo / 19 README tek çağrıda zaman aşımına takılmadan ve yanıt kesilmeden dönüyor.
  *Test:* gerçek listeyle bir batch; süre ve çıktı bütünlüğü.
- [ ] Model tek cevapta tutarlı `{vocabulary, repos}` JSON'u döndürüyor ve tekil etiket oranı
  düşüyor. *Test:* 2-3 tekrar; sözlük boyutu ve tekil etiket oranı ölçümü.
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
4. `Tag with AI` = tam küme önerisi; "Tümünü yeniden etiketle" = **tek çağrı**: tüm repoların
   kısa id/ad/yol/README yolu listesi, tek JSON (`vocabulary` + `repos`), sonuçların tamamı tek
   seferde onay tablosuna düşer; toplu onay/red.
5. `ai_tags.json`: README hash'i + prompt hash'i + sözlük hash'i + bekleyen öneri.
6. Batch parser: bozuk/eksik cevapta bir kez retry; hâlâ eksikse gelen satırlar tabloya girer,
   eksik satırlar eski etiketini korur ve hata gösterir.

**Sonraki dilim (MVP değil):** global serbest etiket yöneticisi (rename/merge/delete UI),
aile etiketleri, GitHub topics, hiyerarşik etiketler.

## Yapılmayanlar (ve Neden)
- **Etiket sayısını 2-3'e indirmek** — kullanıcı zengin (5+) etiket istiyor; sorun sayı değil,
  tutarlılık.
- **Küratörlü başlangıç sözlüğü / kapalı sözlük** — niş repoları genel kategorilere sıkıştırır;
  yarı açık + onaylı büyüme daha uygun.
- **README içeriklerini tek prompt'a gömmek** — uzun README'lerde maliyet/bağlam ve kesilme
  riski; toplu batch yalnızca yolları verir, agent dosyaları kendisi okur.
- **Repo başına ayrı prompt veya sıralı batch** — repolar birbirinin cevabını görmediği için
  ortak sözlük oluşmuyor; toplu akış tek çağrıdır.
- **İki aşamalı (önce sözlük, sonra atama) akış** — tek çağrı kısıtına aykırı; yalnızca dosya
  okuma erişimi sorun çıkarırsa yedek plan.
- **GitHub topics** — 19 repodan yalnız 2'sinde topic var; şu an zayıf kaynak.
- **Global serbest etiket yöneticisi (MVP'de)** — temizlik haritası + onay birleştirme/silme
  ihtiyacını karşılıyor; tam yönetici sonraya.
- **AI etiketlerini otomatik uygulamak** — kullanıcı tüm AI etiketlerinde onay istiyor;
  arka plan mevcut repolara hiç dokunmaz.
- **Arka plan taramasında AI etiketi üretmek** — etiket ekleme yalnızca yeni repo eklenirken
  veya Overview'deki açık aksiyonlarla olur; tarama mevcut repolara yeni etiket eklemez.
- **Tarama-türevi etiketleri her taramada güncellemek** — dil/klasör/platform etiketleri de
  yalnızca repo ilk eklenirken atanır; sonraki taramalar mevcut etiketleri değiştirmez.
- **Repo adı önekinden aile etiketleri** — bağımsız, deterministik bir bonus; bu işin şartı
  değil.
- **Onaysız sözlük öğrenme** — 61 etiketli dağınıklığı tekrar üretir.

## Açık Sorular
- `repo-tags-batch` ayrı ve kullanıcı-düzenlenebilir bir şablon mu olsun, yoksa batch prompt'u
  kod içinde mi kurgulansın?
- Ortak sözlükte hedef/üst sınır ne olsun (ör. 10-25 ortak etiket)?
- Mevcut etiketler (şu an boş) prompt'a "yeniden kullanılabilir öneri" olarak hep girsin mi?
- README'si olmayan/arşivli repolar tabloda yalnızca türetilmiş etiketle mi kalsın (varsayım:
  evet)?
- Başarı ölçütü: tekil etiket sayısı ve repolar arası ortak etiket oranı için eşik ne?
- Temizlik haritasında olmayan eski etiketler korunacak mı, yoksa ilk toplu yeniden üretimde
  silinecek mi?
- Yeni repo eklenirken AI önerisi de otomatik gelsin mi (onay bekleyerek), yoksa yeni repoda
  yalnızca tarama türevi etiketler mi atansın?

## Uygulama Durumu (2026-12-18)

- **Uygulandı:** `repo-tags` prompt'u repo adı, yolu ve uygulamada o an kullanılan etiket
  sözlüğünü taşır; model mevcut etiketleri yeniden kullanmayı tercih eder. Settings →
  Repository list → Tags altındaki **Tag all repositories** tüm repolar için türetilmiş + AI
  etiketlerini bir onay tablosunda gösterir; **Apply tags** tüm repo etiketlerini (favorites/
  archived hariç) bu kümeyle değiştirir, **Cancel** hiçbir şeyi değiştirmez.
- **Uygulandı (tek çağrı revizyonu):** **Tag all repositories** tüm repoları tek
  `repo-tags-batch` prompt'unda listeler (kısa id, ad, klasör, README yolu, türetilmiş/mevcut
  etiketler); README içeriği gömülmez, warp-agent dosyaları kendisi okur. Cevap tek JSON'da
  ortak `vocabulary` + repo atamalarıdır; tablo tek seferde dolar. Bozuk/eksik cevap bir kez
  yeniden denenir, eksik satırlar eski etiketini korur.
- **Henüz uygulanmadı:** sözlük temizliği haritası, `{reuse,new}` çıktısı ve tek repo
  `Tag with AI` için onaylı tam küme. Şu an `Tag with AI` hâlâ eksikleri ekler.

## Tek Çağrıda Ortak Etiketleme (2026-12-18 revizyonu)

### Problem Statement
"Tag all repositories" tüm repoları aynı AI cevabında göremediği için repolar birbirinden
habersiz etiketler üretiyor; ortak bir sözlük oluşmuyor. **How Might We:** tek çağrıda tüm
repolar için tutarlı, paylaşılan etiketler üretmek?

### Recommended Direction
Tüm repolar tek prompt'ta, kısa id + ad + klasör yolu + README yolu + türetilmiş/mevcut
etiketlerle listelenir. README içeriği gömülmez; agent dosyaları kendi okur. Model tek JSON'da
önce ortak sözlüğü (`vocabulary`), sonra her repo için 5-8 etiketi (`repos`) döndürür. İstemci
id → klasör eşlemesiyle mevcut onay tablosunu **tek seferde** doldurur; Apply/Cancel değişmez.
Cevap bozuk/eksikse bir kez yeniden denenir; hâlâ eksikse gelen satırlar tabloya girer, eksik
satırlar eski etiketini korur ve hata gösterir. Türetilmiş etiketler (klasör/dil/platform) yine
istemcide hesaplanır. Çıktı biçimi `{"vocabulary": [...], "repos": {"r01": [...]}}`; kısa id'ler
uzun yolların yanlış kopyalanma riskini sıfırlar.

### Key Assumptions to Validate
- [ ] warp-agent'ın General workspace'i verilen mutlak yollardaki README'leri okuyabiliyor ve bu,
  arka plan çalıştırmasında interaktif izin beklemeden tamamlanıyor — 2 repoluk deneme; izin
  olaylarını izle.
- [ ] 22 repo + 19 README tek çağrıda zaman aşımına/kesilmeye takılmıyor — gerçek listeyle bir
  deneme.
- [ ] Model tutarlı `{vocabulary, repos}` JSON'u döndürüyor — 2-3 deneme, sözlük boyutu ve tekil
  etiket oranı ölçümü.
- [ ] Araç kullanımıyla oluşan gecikme/maliyet kabul edilebilir.
- [ ] Sözlük hedefi (ör. 10-25 ortak etiket) ve repo başına 5-8 etiket uygulanabilir.

### MVP Scope
- "Tag all repositories" için tek batch prompt'u ve tek warp-agent çağrısı; mevcut per-repo
  akışı (yeni repo / Status kartı) ayrı kalır.
- Yeni kullanıcı-düzenlenebilir `repo-tags-batch` şablonu (veya ayrı builder); per-repo
  `repo-tags` dokunulmaz. Batch prompt araç kullanımına izin verir (`NO_TOOLS_SUFFIX` yalnızca
  per-repo prompt'ta kalır).
- Toleranslı batch parser, bir kez retry, tek `UiEvent` ile tabloyu doldurma.
- Eksik/hatalı satır davranışı + tablo testleri (Apply/Cancel/retry/partial).
- Prompt'ta README **yolu** var, içeriği yok.

### Not Doing (and Why)
- **README içeriklerini prompt'a gömmek** — kullanıcı yolu seçti; yedek plan ancak araç erişimi
  çalışmazsa.
- **Repo başına ayrı prompt veya sıralı sözlük taşıma** — asıl sorun bu; tek çağrıda çözülüyor.
- **İki aşamalı (önce sözlük, sonra atama) akış** — tek çağrı kısıtına aykırı; yalnızca araç
  erişimi sorun çıkarırsa yedek.
- **Onaysız otomatik uygulama** — tablo + onay yapısı korunuyor.
- **Sözlük temizleme/rename haritası** — ayrı fikir.
- **Tek repo "Tag with AI" / yeni repo otomatik etiketi** — bu işin kapsamı dışında.
- **Satır bazlı onay/ret** — tek Apply/Cancel yeterli.

### Open Questions
- `repo-tags-batch` ayrı bir şablon mu olsun, yoksa prompt kod içinde mi kurgulansın?
- Ortak sözlükte üst sınır/hedef ne olsun?
- Mevcut etiketler (şu an boş) prompt'a "yeniden kullanılabilir öneri" olarak hep girsin mi?
- README'si olmayan/arşivli repolar tabloda türetilmiş etiketle mi kalsın (varsayım: evet)?
- Başarı ölçütü: tekil etiket sayısı ve repolar arası ortak etiket oranı için eşik?
