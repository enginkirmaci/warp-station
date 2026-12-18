# Niyet Beyanı — Repo Otomatik Etiketleme

Tarih: 2026-12-18
Durum: Onaylandı ("evet")

## Sonuç

Repo etiketleri otomatik doğsun: repo'nun klasör/root konumundan, dilinden ve
README'sinden AI ile çıkarılan etiketler. Ayrıca repo detayındaki Status
kartının etiket alanında "AI ile oluştur" ile o repo için anında AI etiketi
üretilebilsin. Tag filtresi elle etiketleme gerektirmeden işe yarasın.

## Kullanıcı

warp-station repo listesini ve tag filtresini kullanan kişi (uygulamanın sahibi).

## Neden şimdi

Elle etiketlemek bakım yükü; filtre ancak etiketler dolu olunca işe yarıyor.

## Başarı

- Tarama sırasında arka planda etiketler kendiliğinden dolar.
- Status kartından AI ile anında etiket üretilebilir.
- AI ve elle eklenen etiketler ayırt edilmeden aynı görünür, düzenlenip
  silinebilir.

## Kısıt

- AI yalnızca README'den ve uygulamanın mevcut AI yüzeyiyle (warp-agent/DSH)
  çalışır.
- AI enable kutusu kapalıyken ne taramada AI etiketi üretilir ne de "AI ile
  oluştur" görünür.
- Klasör/root ve dil etiketleri bu kutudan bağımsız üretilir.
- AI, var olan etiketleri silmeden eksikleri ekler; silme/düzenleme özel bir
  dışlama yaratmaz, akış aynen devam eder.

## Kapsam dışı

- Elle etiketlemenin kaldırılması.
- "AI bu etiketi bir daha üretmesin" listesi.
- AI için yeni bir model altyapısı.
- Etiketlerin onaya sunulması.

## Konuşmadan çıkan ek kararlar

- Etiket kaynakları: klasör, root, dil, README.
- AI etiketleme tarama sırasında arka planda çalışır; ayrı bir enable kutusu
  yalnızca AI'ı kapatır.
- Elle tetikleme yüzeyi: repo detayındaki Status kartının etiket alanıdır
  (etiket çipleri ve "Add tag").
- AI akışı mevcut etiketleri silmeden eksikleri ekler; kullanıcı silmesi akışı
  değiştirmez.

## Revizyon (2026-12-18)

- Etiketler bir repoya **ilk eklendiğinde** atanır: tarama türevi etiketler
  (klasör/kök, dil, platform) ve `auto_tag_with_ai` açıksa AI README etiketleri.
  Sonraki taramalar mevcut repoların etiketlerini eklemez, değiştirmez, silmez.
- AI etiketleme yalnızca yeni repo eklenirken ve Overview'deki **Tag with AI**
  aksiyonuyla (ileride açık "tümünü yeniden etiketle" ile) çalışır; arka plan
  taraması mevcut repolara dokunmaz.
- AI etiketlerinin onaylı sözlük/temizlik akışı ve tüm AI etiketlerinde onay
  `docs/ideas/ai-tag-vocabulary.md` fikrinde ele alınıyor; henüz uygulanmadı.

## Revizyon 2 (2026-12-18)

- AI prompt'u artık repo adı + yolu ve uygulamada o an kullanılan etiket
  sözlüğünü taşır; model mevcut etiketleri yeniden kullanmayı tercih eder.
- Settings → Repository list → Tags altında **Tag all repositories** vardır:
  her repo için türetilmiş + AI etiketleri bir onay tablosunda gösterilir;
  **Apply tags** tüm repo etiketlerini (favorites/archived hariç) bu kümeyle
  değiştirir, **Cancel** hiçbir şeyi değiştirmez. Tablo AI anahtarı açık ve
  warp-agent kullanılabilirken görünür.
- Status kartındaki tek repo **Tag with AI** hâlâ eksikleri ekler, silmez.

## Revizyon 3 (2026-12-18)

- **Tag all repositories** artık tüm repolar için **tek çağrı** yapar: prompt'ta
  kısa id, ad, klasör yolu, README yolu (içerik değil) ve türetilmiş/mevcut
  etiketler vardır. warp-agent README'leri yollardan kendisi okur; cevap tek
  JSON'da ortak `vocabulary` + repo başına etiket atamalarıdır. Tablo tek
  seferde dolar; `shared vocabulary` tablonun üstünde gösterilir.
- Bozuk/eksik cevap bir kez yeniden denenir; hâlâ eksik satırlar eski
  etiketini korur ve hata gösterir. Apply/Cancel davranışı değişmedi.
- Yeni repo ekleme ve Status kartındaki tek repo **Tag with AI** akışı repo
  başına prompt kullanmaya devam eder.
