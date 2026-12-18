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
