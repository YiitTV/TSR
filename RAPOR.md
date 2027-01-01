# TSR (RustMC): proje raporu ve devir notu

Rust ile sıfırdan yazılan Minecraft Java Edition sunucusu. Hedef sürüm **1.21.11, protokol 774**.
Rapor tarihi: 13 Aralık 2026.

Projenin amacı, değiştirilmemiş bir vanilla istemcinin bağlanıp vanilla 1.21.11 ile aynı davranışı görmesi. Bu belge projeyi devralacak kişi ya da yapay zekâ için yazıldı: önce şu anki durum ve yarım işler, sonra yapılanlar, en sonda sıradaki işler var.

## 1. Şu anki durum

| Konu | Durum |
|---|---|
| Derleme | `cargo build --offline -p mc-server` geçti. Kullanılmayan kod uyarıları sürüyor. |
| Testler (13 Aralık) | `mc-server` için 792, `mc-protocol` için 64 test geçti. 4 birim testi ve 1 dokümantasyon testi atlandı. |
| Kod boyutu | Yaklaşık 110.000 satır Rust (üretilmiş tablolar dahil) |
| Gerçek istemci | Temel oyun ve vanilla arazi denendi. Son eklenenler denenmedi (bkz. bölüm 3) |

### 13 Aralık sunucu çalışmaları

Son turdaki değişiklikler, ölçümler ve kalan işler [EKSIKLER.md](EKSIKLER.md) içinde. Dört yerel istemcili bağlantı testi beş saniyelik kapanış sınırı korunarak geçti. Bu senaryo çevrimdışı kimlik doğrulama, iki chunk görüş mesafesi ve kapalı doğal mob doğması ile çalışıyor.

- Ağ katmanı, başka bir olay paket okumayı yarıda kestiğinde okunan uzunluk ve gövde baytlarını koruyor. Test, şifreli iki paketin kesintilerden sonra sırayla okunmasını doğruluyor.
- Her bağlantının chunk akışında üretimdeki ve gönderilmeyi bekleyen paketlerin toplamı en fazla `chunkgen::workers()` kadar. Gönderim sırası için alan bir kez sıralanıyor.
- Konsol veya yetki seviyesi 2 ve üzerindeki oyuncular `/tps` ile son 60 saniyeyi izleyebilir. Oyun saati, varlıklar ve bloklar ayrı çalışıyor. Her biri için hedef saniyede 20 tick. p95, ölçümlerin yüzde 95’inin aşmadığı süreyi milisaniye cinsinden gösteriyor. Varlık ve blok ölçümü iş parçacığı bekleme süresini içeriyor. Disk kaydı bu süreye dahil değil.
- Aynı kayıt dosyasına eşzamanlı yazma işlemleri sıraya alınıyor. Varlıklar ve hayvan durumları aynı anda okunuyor. Hayvan dosyası yazılamazsa hata çağırana iletiliyor. İki ayrı dosyanın birlikte güncellenmesi kesintilere karşı hâlâ atomik değil.
- Kovan kırıldığında arılar sonuç nesnesine bir kez aktarılıyor. Bu kuralın oyuna bağlanması hâlâ bekliyor. Lav testi artık tek bir belirlenmiş konumu sınadığı için rastgele örneklemeye bağlı değil.
- Yeni tohumlarda başlangıç noktası su altındaysa önce seyrek aralıklarla olası kara noktaları bulunuyor, ardından gerçek zemin yüksekliği doğrulanıyor. Eski dünyaların arama sırası korundu. Tick zamanlayıcıları işletim sisteminin kısa gecikmelerinden sonra ilk 50 ms takvimine dönüyor.

### Yerel açılış ve kayıt denemesi

Derlemeden sonra `python tools/smoke_server.py` komutu geçici bir dünya açıyor, konsoldan `seed`, `tps`, `save-all` ve `stop` çalıştırıyor. Kayıtları kontrol edip aynı dünyayı ikinci kez açıyor. Yalnızca yerel bağlantıları kabul ediyor ve denemenin sonunda geçici klasörü temizliyor.

Geliştirme derlemesinde `--seed -42 --view-distance 3` ile 49 chunk dahil açılış yaklaşık 2 saniye sürdü. `--seed 0 --view-distance 8` ile 289 chunk dahil iki ölçüm 13,92 ve 8,80 saniyeydi. Ölçümler sırasında başka derleme ve testler de çalışıyordu. Kısa oyuncusuz denemelerde üç döngü de 20 TPS gösterdi. Gerçek oyuncu yükü ve Paper ile karşılaştırma ölçülmedi.

Varsayılan dünyada `ancient_city/walls/intact_horizontal_wall_stairs_5` şablonu için eksik veri uyarısı görüldü. Sunucu açıldı, bu yapı parçası doğrulanamadı.

### Yarım kalan en önemli iş: mobların bağlanması
İki modül kuralları ve verileri içeriyor, birim testleri var, ama **hiçbir yerden çağrılmıyor**. İçlerindeki moblar oyunda yok:

- `aqua_mobs.rs`, `aqua_spawn_data.rs`: mürekkep balığı, yunus, balıklar ve balık kovaları, aksolotl, kaplumbağa, kurbağa, keçi, arı ve kovan, koklayıcı, armadillo, panda, kutup ayısı, yarasa, mooshroom, allay, demir golem, kar golemi.
- `hostile_mobs.rs`, `hostile_data.rs`: husk, drowned, stray, bogged, mağara örümceği, slime, phantom, endermite, creaking, zombi köylü; ayrıca vanilla ışık, sınır ve doğma kuralları.

Yapılacaklar: `mobs.rs` içindeki `MobKind` enum'una türleri eklemek, yapay zekâ, metadata, ses ve ganimeti bağlamak, doğal doğmayı bu tablolara geçirmek, sağ tık etkileşimlerini eklemek. Örnek alınacak modüller: `animals.rs` + `entities/animal_ext.rs`, `sea_mobs.rs`, `nether_mobs.rs`.

## 2. Çalıştırma

Gerekenler: güncel kararlı Rust (edition 2024, en az 1.85). Windows'ta ayrıca Visual Studio Build Tools (C++ ve Windows SDK).

```
cargo run --release -p mc-server
cargo test --workspace
```

- Ayarlar `server.toml` içinde. Sunucu varsayılan olarak yalnızca bu bilgisayardan erişilebilen `127.0.0.1:25565` adresini dinliyor. Dışarı açmak için `bind` değerini `0.0.0.0:25565` yapın.
- `online_mode = true`: Mojang hesabı doğrulanıyor.
- Sunucu konsoluna komut yazılabiliyor. İlk yetki için: `op <oyuncu>`.
- Hata ayıklamada en çok işe yarayan kaynak istemcinin `logs/latest.log` dosyası. Paket veya metadata hatası istemciyi düşürür ve nedeni orada yazar.

### Dünya ayarları
- Yeni dünyalarda `game.seed` üç boyutun üretiminde kullanılıyor. `0`, eski sürümlerin sabit arazi tohumunu seçiyor. `/seed` bu durumda `0` gösteriyor. Değer `<world.path>/worldgen/seed` dosyasında saklanıyor. Mevcut dünya farklı bir tohumla açılmıyor. Farklı bir tohum denemek için yeni bir `world.path` seçin. Yedek alırken dünya klasörünü bütünüyle dahil edin.
- `game.spawn_protection`, Overworld’de güncel dünya doğma noktası etrafındaki kare alanın blok cinsinden yarıçapı. Sınır dahil. Yarıçap sıfırsa veya operatör listesi boşsa koruma kapalı. Operatörler UUID ile muaf tutuluyor. Koruma oyuncunun doğrudan blok işlemlerini denetliyor. Dolaylı fizik etkileri kapsam dışında.

## 3. Gerçek istemcide denenenler

Geliştirme boyunca Fabric 1.21.11 istemcisiyle denendi. Kullanıcı şu aşamalardan sonra bağlandığını ve çalıştığını onayladı:

1. Giriş, kayıt verileri, etiketler ve yükleme ekranı düzeltmeleri.
2. Fırın, düşen eşyalar, dövüş ve ilk moblar.
3. Vanilla arazi, biyomlar, mağaralar, ağaçlar ve ilk yapılar (köy, maden, karakol).

Bu onaylar genel bağlantı içindi; her özellik tek tek denenmedi. **Yalnızca birim testiyle doğrulananlar:**

- Kale, okyanus anıtı, antik şehir, bastion, deneme odaları, orman konağı ve tapınaklar. Test sunucusuna yüklendi, oyunda onaylanmadı.
- Rastgele tick ve tarım, hayvan üretme ve binme, tekne, maden arabası, ray, tablo, çerçeve, zırh standı. Hiçbir zaman istemciyle çalıştırılmadı.

## 4. Yapılanlar

**Protokol ve bağlantı:** durum, giriş, şifreleme, sıkıştırma, yapılandırma aşaması, kayıt verileri, vanilla etiketleri, chunk ve ışık paketleri, blok varlıkları, boss bar, skin katmanları.

**Oyuncu ve sunucu:** çok oyunculu görünürlük, sohbet, tab listesi, op/ban/whitelist (vanilla JSON biçimi), zaman, hava, zorluk, oyun kuralları, görüş mesafesine göre paket gönderimi, oyuncu ve dünya kaydı.

**Komutlar:** `/help /list /msg /me /kill /gamemode /tp /give /time /weather /difficulty /gamerule /say /clear /seed /summon /setblock /fill /effect /enchant /xp /spawnpoint /setworldspawn /tellraw /title /kick /ban /ban-ip /pardon /pardon-ip /banlist /whitelist /op /deop /save-all /stop`. `@a @p @r @s @e` seçicileri ve tab tamamlama çalışıyor.

**Hayatta kalma:** açlık, can yenilenmesi, düşme, boğulma, yanma, XP, yatak, yemek, iksir etkileri, ölüm ve yeniden doğma.

**Eşya ve bloklar:** 1166 blok, vanilla craft ve pişirme tarifleri, dayanıklılık, 43 büyü tanımı, büyü masası, örs, bileği taşı, fırın çeşitleri, simya standı ve 46 iksir, sandık, huni, dağıtıcı, bırakıcı, tabela, köylü ticareti.

**Dünya mekaniği:** su ve lav akışı, düşen bloklar, ateş, chunk'lar arası ışık, kızıltaş (toz, meşale, tekrarlayıcı, karşılaştırıcı, piston, gözlemci, lamba, TNT, basınç plakası), raylar, rastgele tick, ekin ve ağaç büyümesi, kemik tozu, kompost, bakır oksitlenmesi, yıldırım.

**Dövüş:** saldırı bekleme süresi, kritik vuruş, zırh, geri itilme, PvP, yay ve diğer fırlatılanlar, patlama.

**Moblar (oyunda var olanlar):** inek, domuz, koyun, tavuk, tavşan, kurt, kedi, oselot, papağan, tilki, at ailesi, lama, deve, strider, köylü, zombi, iskelet, creeper, örümcek, cadı, vindicator, evoker, gardiyan, yaşlı gardiyan, gümüşçün, enderman, ender ejderhası ve Nether mobları (zombi piglin, ghast, blaze, magma küpü, wither iskeleti, piglin, hoglin).

**Araç ve dekor varlıkları:** tekneler, beş çeşit maden arabası, eşya çerçevesi, tablo, zırh standı, tasma düğümü, end kristali.

**Dünya üretimi:** Overworld, Nether ve End, oyunun kendi verisinden üretiliyor: yoğunluk fonksiyonları, aquifer, biyom seçici, yüzey kuralları, oyucular, feature sistemi, jigsaw ve NBT şablonları. Üretim çok çekirdekli; 17×17 chunk'lık doğma alanı 16 çekirdekte yaklaşık 2 saniyede hazırlanıyor (tek çekirdekte 12 saniye).

## 5. Doğrulanması gereken noktalar

Bazı kısımlar kaynakla karşılaştırılmadan, bilinen vanilla davranışından yazıldı. Sorun çıkarsa önce bunlara bakın:

- **Hayvan metadata indeksleri** (`animals.rs`): kurt, kedi, at, lama ve omuz papağanı. Yanlış indeks istemciyi düşürebilir. minecraft-data `entities.json` içindeki `metadataKeys` ile karşılaştırılmalı.
- **At envanteri:** Open Horse Screen paketi kodlanıyor ama gönderilmiyor. Eşek ve lama sandıkları bu yüzden kullanılamıyor.
- **Menü türü numaraları** (`play.rs` içindeki `MENU_*`) ve köylü meslek numaraları.
- **Büyü masası ve örs** pencere özellikleri (Set Container Property).
- **Biyom parametre tablosu ve tohumlama:** aynı tohumla vanilla'nın birebir aynısı çıktığı doğrulanmadı. Kale halkalarının tohumu da kesin değil.
- **Yakıt, kompost ve ticaret tabloları:** istemci jar'ında olmadığı için elle yazıldı.

### Bilinen basitleştirmeler
- Lingering iksir, splash gibi davranıyor. Evoker diş ve vex çağırmıyor.
- Deneme doğurucuları ve kasalar yalnızca blok; warden doğmuyor.
- Pistonlarda animasyon yok, varlıkları itmiyor.
- Ticaret 2. seviyeye kadar; sonraki seviyelerde yeni teklif yok.
- Okyanus anıtının ve orman tapınağının bazı iç bölümleri vanilla'dan farklı.
- Tasmalar sunucu yeniden başlayınca kaydedilmiyor.

## 6. Kod haritası

İki paket var: `crates/mc-protocol` (paket kodlama) ve `crates/mc-server` (oyun mantığı). Çoğu modülün başında ne yaptığını anlatan bir açıklama bulunuyor.

| Nerede | Ne var |
|---|---|
| `mc-protocol/src/play.rs` | Oyun aşaması paket numaraları ve kodlayıcıları |
| `mc-protocol/src/registries.rs`, `slot.rs` | Kayıt verileri; eşya ve bileşen kodlaması |
| `mc-server/src/connection.rs` | Oyuncu başına ana döngü, gelen paketlerin dağıtımı |
| `players.rs` | Çevrimiçi oyuncular, yayın, oyuncuya komut kanalı |
| `entities.rs`, `entities/` | Varlık yöneticisi, saniyede 20 tick, kayıt |
| `mobs.rs` ve `*_mobs.rs`, `animals.rs` | Mob tanımları ve yapay zekâ |
| `world.rs` | Boyutlar, kayıt. Yalnızca oyuncu değişiklikleri saklanır |
| `block_ticks.rs`, `random_ticks.rs`, `redstone.rs` | Zamanlanmış tick, rastgele tick, kızıltaş |
| `container.rs`, `interact.rs`, `placement.rs` | Pencereler, sağ tık, blok yerleştirme |
| `lighting.rs`, `chunkgen.rs` | Işık motoru, paralel chunk üretimi |
| `worldgen/` | Vanilla dünya üretimi; `features/` ve `structure/` alt sistemleri |
| `commands/` | Ayrıştırıcı, seçiciler, Brigadier ağacı, komutlar |
| `tools/` | Üretilmiş tabloları yeniden oluşturan Python betikleri |

**Kayıt uyarısı:** dünyada yalnızca üretilen araziden farklı bloklar saklanıyor. Dünya üretimi kodu değişirse eski dünyalar yeni arazinin üstünde bozuk görünür. Özel biçim kullanılıyor, Anvil (`.mca`) desteği yok.

## 7. Veri kaynakları

Paket numarası, metadata indeksi ve blok durumu tahmin edilmemeli. Kullanılan iki kaynak:

- **PrismarineJS minecraft-data**, `data/pc/1.21.11`: `protocol.json`, `blocks.json`, `items.json`, `entities.json`, `loginPacket.json`. <https://github.com/PrismarineJS/minecraft-data>
- **Minecraft 1.21.11 istemci jar'ı**: `data/minecraft/**` altındaki tarifler, etiketler, ganimet tabloları, dünya üretimi ve yapı şablonları.

Üretilmiş çıktılar projede hazır olduğu için derlemek bu dosyaları gerektirmiyor; yalnızca `tools/` betiklerini çalıştırmak gerektiriyor. Çoğu betik yolları argüman olarak alıyor. `gen_animal_spawns.py`, `gen_animal_variants.py`, `gen_aqua_spawns.py` ve `gen_hostile_data.py` içinde ise yollar sabit yazılı; başka bilgisayarda düzenlenmeleri gerekir.

## 8. GitHub'a yüklemeden önce

`crates/mc-server/src/worldgen/data/` ve `worldgen/structures_data/` klasörleri doğrudan Minecraft'ın jar dosyasından alınmış veri içeriyor. Özellikle `templates.pack` ve `legacy.pack`, Mojang'ın yapı şablonlarının kendisi. Bunları herkese açık bir depoda dağıtmak Minecraft EULA'sına aykırı olabilir. Seçenekler:

- Depoyu **gizli (private)** tutmak. En kolayı bu.
- Herkese açık olacaksa bu iki klasörü depodan çıkarıp her geliştiricinin kendi jar'ından `tools/` betikleriyle üretmesini istemek. Derleme bu dosyalara bağlı olduğu için kurulum adımına eklenmeli.

Kodun lisansı MIT (GitHub deposundaki `LICENSE`). Bu lisans Minecraft'tan alınan veri dosyalarını kapsamaz; onlar Mojang'a aittir.

## 9. Sıradaki işler

1. Bölüm 1'deki mobları oyuna bağlamak.
2. Bölüm 5'teki metadata indekslerini doğrulamak, ardından hayvanları, araçları ve tarımı gerçek istemciyle denemek.
3. Gerçek istemcilerle eşzamanlı keşif ve yoğun blok değişimi sırasında `/tps`, bellek ve bağlantı gecikmesini ölçmek.
4. **Baskınlar ve boss'lar:** pillager, ravager, vex, warden ve sculk, breeze, deneme doğurucusu ve kasa, wither, End şehri, shulker, end gateway.
5. **Eşyalar ve işlevsel bloklar:** elitra, havai fişek, trident, arbalet, kalkan, haritalar, pusula, demirci masası ve süslemeler, dokuma tezgâhı, taş kesici ekranı, kitaplar, işaret feneri, conduit, respawn anchor, ender sandığı, shulker kutusu, bundle, crafter, nota bloğu, müzik kutusu, kazan, mumlar.
6. **Sistemler:** başarımlar, istatistikler, tarif kitabı, skor tablosu, takımlar, dünya sınırı, partiküller, veri paketleri ve `/execute`, `/locate`, `/data`, `/clone` gibi kalan komutlar.
7. Anvil dünya biçimi desteği.
