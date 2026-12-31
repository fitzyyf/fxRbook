//! 内置演示书生成（中文多角色 EPUB、PDF 原版书、英文多角色与翻译 EPUB）+ 纯 Rust PNG 编码器。
//! 仅在首次运行时写入 data_dir/samples/，不污染用户文档目录。

use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;

use crate::pdf_engine::create_sample_pdf;

// ---------------- PNG 编码（无压缩 deflate 存储块，纯 std） ----------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc_buf = Vec::with_capacity(4 + payload.len());
    crc_buf.extend_from_slice(kind);
    crc_buf.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
    out
}

pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width as usize) * (height as usize) * 4);
    let mut raw = Vec::with_capacity(rgba.len() + height as usize);
    for y in 0..height as usize {
        raw.push(0u8); // filter None
        raw.extend_from_slice(&rgba[y * (width as usize) * 4..(y + 1) * (width as usize) * 4]);
    }
    // zlib header + stored deflate blocks
    let mut z = vec![0x78, 0x01];
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65535).min(raw.len());
        let is_last = end == raw.len();
        z.push(if is_last { 1u8 } else { 0u8 });
        let len = (end - offset) as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(&raw[offset..end]);
        offset = end;
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&png_chunk(b"IDAT", &z));
    png.extend_from_slice(&png_chunk(b"IEND", &[]));
    png
}

// ---------------- 几何封面插画 ----------------

struct CanvasRgb {
    w: usize,
    h: usize,
    buf: Vec<u8>,
}

impl CanvasRgb {
    fn new(w: usize, h: usize) -> Self {
        Self { w, h, buf: vec![255; w * h * 4] }
    }

    fn blend_px(&mut self, x: i32, y: i32, c: [u8; 3], alpha: f32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let o = ((y as usize) * self.w + x as usize) * 4;
        let a = alpha.clamp(0.0, 1.0);
        for ch in 0..3 {
            self.buf[o + ch] = (self.buf[o + ch] as f32 * (1.0 - a) + c[ch] as f32 * a).round() as u8;
        }
        self.buf[o + 3] = 255;
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, c: [u8; 3], alpha: f32) {
        let x0 = (cx - r - 1.0).floor() as i32;
        let x1 = (cx + r + 1.0).ceil() as i32;
        let y0 = (cy - r - 1.0).floor() as i32;
        let y1 = (cy + r + 1.0).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                if d <= r {
                    self.blend_px(x, y, c, alpha);
                }
            }
        }
    }

    fn polygon(&mut self, pts: &[(f32, f32)], c: [u8; 3], alpha: f32) {
        let min_y = pts.iter().map(|p| p.1).fold(f32::INFINITY, f32::min).floor() as i32;
        let max_y = pts.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max).ceil() as i32;
        for y in min_y.max(0)..=max_y.min(self.h as i32 - 1) {
            let py = y as f32 + 0.5;
            let mut xs: Vec<f32> = Vec::new();
            for i in 0..pts.len() {
                let (x1, y1) = pts[i];
                let (x2, y2) = pts[(i + 1) % pts.len()];
                if (y1 <= py && y2 > py) || (y2 <= py && y1 > py) {
                    xs.push(x1 + (py - y1) * (x2 - x1) / (y2 - y1));
                }
            }
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            for pair in xs.chunks_exact(2) {
                let sx = pair[0].ceil().max(0.0) as i32;
                let ex = pair[1].floor().min(self.w as f32 - 1.0) as i32;
                for x in sx..=ex {
                    self.blend_px(x, y, c, alpha);
                }
            }
        }
    }

    fn to_png(&self) -> Vec<u8> {
        encode_png_rgba(self.w as u32, self.h as u32, &self.buf)
    }
}

fn draw_lighthouse_cover(palette: u32) -> Vec<u8> {
    let (w, h) = (360, 480);
    let mut cv = CanvasRgb::new(w, h);
    let (sky_top, sky_bot, tower_accent, sea_dark) = match palette {
        1 => ([28, 22, 48], [118, 62, 72], [232, 166, 76], [26, 30, 52]),
        _ => ([20, 42, 62], [92, 132, 142], [206, 82, 62], [18, 48, 64]),
    };
    for y in 0..h {
        let t = (y as f32 / h as f32).min(1.0);
        let c = [
            (sky_top[0] as f32 * (1.0 - t) + sky_bot[0] as f32 * t) as u8,
            (sky_top[1] as f32 * (1.0 - t) + sky_bot[1] as f32 * t) as u8,
            (sky_top[2] as f32 * (1.0 - t) + sky_bot[2] as f32 * t) as u8,
        ];
        for x in 0..w {
            cv.blend_px(x as i32, y as i32, c, 1.0);
        }
    }
    // 月光与星点
    cv.circle(272.0, 92.0, 46.0, [255, 232, 170], 0.12);
    cv.circle(272.0, 92.0, 28.0, [252, 234, 182], 1.0);
    for (sx, sy) in [(42, 38), (92, 66), (158, 32), (210, 74), (318, 48), (64, 128), (178, 118)] {
        cv.circle(sx as f32, sy as f32, 1.8, [255, 244, 210], 0.85);
    }
    // 灯塔光束（双向）
    cv.polygon(&[(126.0, 136.0), (360.0, 52.0), (360.0, 214.0)], [255, 222, 128], 0.28);
    cv.polygon(&[(126.0, 136.0), (0.0, 70.0), (0.0, 200.0)], [255, 222, 128], 0.18);
    cv.circle(126.0, 136.0, 18.0, [255, 230, 150], 0.35);
    cv.circle(126.0, 136.0, 9.0, [255, 244, 198], 1.0);
    // 塔身（白色与条纹）
    cv.polygon(&[(112.0, 158.0), (140.0, 158.0), (162.0, 398.0), (90.0, 398.0)], [241, 238, 228], 1.0);
    for (y0, y1) in [(192.0, 224.0), (262.0, 294.0), (332.0, 364.0)] {
        let t0 = (y0 - 158.0) / (398.0 - 158.0);
        let t1 = (y1 - 158.0) / (398.0 - 158.0);
        let xl0 = 112.0 + (90.0 - 112.0) * t0;
        let xr0 = 140.0 + (162.0 - 140.0) * t0;
        let xl1 = 112.0 + (90.0 - 112.0) * t1;
        let xr1 = 140.0 + (162.0 - 140.0) * t1;
        cv.polygon(&[(xl0, y0), (xr0, y0), (xr1, y1), (xl1, y1)], tower_accent, 1.0);
    }
    // 灯室与顶盖
    cv.polygon(&[(104.0, 158.0), (148.0, 158.0), (148.0, 150.0), (104.0, 150.0)], [30, 38, 48], 1.0);
    cv.polygon(&[(102.0, 150.0), (126.0, 116.0), (150.0, 150.0)], [30, 38, 48], 1.0);
    cv.polygon(&[(102.0, 124.0), (126.0, 108.0), (150.0, 124.0)], [30, 38, 48], 1.0);
    // 塔底岩石与海浪
    cv.polygon(&[(0.0, 420.0), (72.0, 388.0), (188.0, 384.0), (262.0, 408.0), (360.0, 416.0), (360.0, 480.0), (0.0, 480.0)], sea_dark, 1.0);
    for row in 0..6 {
        let base_y = 392.0 + row as f32 * 16.0;
        let col = [
            (28 + row * 6).min(255) as u8,
            (74 + row * 7).min(255) as u8,
            (92 + row * 7).min(255) as u8,
        ];
        for y in base_y as i32..(base_y + 7.0) as i32 {
            for x in 0..w {
                let wy = base_y + (x as f32 * 0.045 + row as f32 * 1.7).sin() * 4.0;
                if (y as f32) >= wy && (y as f32) <= wy + 6.0 {
                    cv.blend_px(x as i32, y, col, 0.85);
                }
            }
        }
    }
    cv.to_png()
}

// ---------------- EPUB 打包 ----------------

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn write_sample_epub(
    path: &Path,
    title: &str,
    author: &str,
    lang: &str,
    cover_png: &[u8],
    chapters: &[(String, Vec<String>)],
) -> Result<(), String> {
    use std::io::{Cursor, Write};
    let buf = Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(buf);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("mimetype", stored).map_err(|e| e.to_string())?;
    zip.write_all(b"application/epub+zip").map_err(|e| e.to_string())?;

    zip.start_file("META-INF/container.xml", deflated).map_err(|e| e.to_string())?;
    zip.write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>")
        .map_err(|e| e.to_string())?;

    zip.start_file("OEBPS/cover.png", deflated).map_err(|e| e.to_string())?;
    zip.write_all(cover_png).map_err(|e| e.to_string())?;

    // OPF
    let mut manifest = String::new();
    let mut spine = String::new();
    let mut nav_lis = String::new();
    for (i, (ch_title, _)) in chapters.iter().enumerate() {
        let id = format!("ch{}", i + 1);
        manifest.push_str(&format!("<item id=\"{id}\" href=\"ch_{i}.xhtml\" media-type=\"application/xhtml+xml\"/>\n"));
        spine.push_str(&format!("<itemref idref=\"{id}\"/>\n"));
        nav_lis.push_str(&format!("<li><a href=\"ch_{i}.xhtml\">{}</a></li>\n", xml_escape(ch_title)));
    }
    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<package xmlns=\"http://www.idpf.org/2007/opf\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" version=\"3.0\" unique-identifier=\"bookid\">\n\
<metadata><dc:identifier id=\"bookid\">fxrbook-sample-{lang}-{title}</dc:identifier><dc:title>{}</dc:title><dc:creator>{}</dc:creator><dc:language>{}</dc:language><meta name=\"cover\" content=\"cover-img\"/></metadata>\n\
<manifest>\n<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n<item id=\"cover-img\" href=\"cover.png\" media-type=\"image/png\" properties=\"cover-image\"/>\n{manifest}</manifest>\n\
<spine>\n{spine}</spine>\n</package>",
        xml_escape(title),
        xml_escape(author),
        xml_escape(lang)
    );
    zip.start_file("OEBPS/content.opf", deflated).map_err(|e| e.to_string())?;
    zip.write_all(opf.as_bytes()).map_err(|e| e.to_string())?;

    let nav = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\"><head><title>目录</title></head><body><nav epub:type=\"toc\"><h1>目录</h1><ol>{nav_lis}</ol></nav></body></html>"
    );
    zip.start_file("OEBPS/nav.xhtml", deflated).map_err(|e| e.to_string())?;
    zip.write_all(nav.as_bytes()).map_err(|e| e.to_string())?;

    for (i, (ch_title, paras)) in chapters.iter().enumerate() {
        let body: String = paras.iter().map(|p| format!("<p>{}</p>\n", xml_escape(p))).collect();
        let html = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{}</title></head><body><h1>{}</h1>\n{body}</body></html>",
            xml_escape(ch_title),
            xml_escape(ch_title)
        );
        zip.start_file(format!("OEBPS/ch_{i}.xhtml"), deflated).map_err(|e| e.to_string())?;
        zip.write_all(html.as_bytes()).map_err(|e| e.to_string())?;
    }

    let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("写入示例 EPUB 失败：{e}"))
}

/// 确保内置示例书存在，返回 [中文多角色 EPUB, PDF 演示本, 英文多角色与翻译 EPUB]。
pub fn ensure_sample_books(data_dir: &Path) -> Vec<PathBuf> {
    let dir = data_dir.join("samples");
    let marker = dir.join(".samples_v1");
    let zh_epub = dir.join("雨夜灯塔 · 多角色有声书.epub");
    let zh_pdf = dir.join("雨夜来信 · PDF 原版演示.pdf");
    let en_epub = dir.join("The Lighthouse Letters · 英文伴读翻译.epub");

    if !marker.exists() || !zh_epub.exists() || !zh_pdf.exists() || !en_epub.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = write_sample_epub(&zh_epub, "雨夜灯塔", "阅伴原创 · 林屿", "zh-CN", &draw_lighthouse_cover(0), &zh_chapters());
        let pdf_chs: Vec<(String, Vec<String>)> = zh_pdf_chapters();
        let _ = create_sample_pdf(&zh_pdf, "雨夜来信", &pdf_chs);
        let _ = write_sample_epub(
            &en_epub,
            "The Lighthouse Letters",
            "FxRbook Studio",
            "en-US",
            &draw_lighthouse_cover(1),
            &en_chapters(),
        );
        let _ = std::fs::write(&marker, b"v1");
    }
    vec![zh_epub, zh_pdf, en_epub]
}

fn zh_chapters() -> Vec<(String, Vec<String>)> {
    vec![
        (
            "第一章 海雾里的灯光".to_string(),
            vec![
                "傍晚六点，海雾像一层浸了水的棉纱，把整座青屿岛裹得严严实实。林晚踩着湿滑的石阶往灯塔走，风衣下摆沾满了细小的水珠。".to_string(),
                "灯塔底层的铁门虚掩着，里面透出一点昏黄的暖光。她刚推开门，一个低沉的声音就从楼梯转角传了过来。".to_string(),
                "林晚压低声音说：「别出声，楼上有人。」".to_string(),
                "跟在她身后的陈默立刻停住了脚步。他侧耳听了听，头顶的木楼梯上确实传来极轻的脚步声，一步一步，像是在搬运什么沉重的东西。".to_string(),
                "陈默笑着摇了摇头，轻声说：「也许是守塔人老周回来了，你紧张得像在拍谍战片。」".to_string(),
                "「老周上周就去镇上修船了，」苏离从门外的雾里走进来，手里拿着一台老式短波收音机，「而且你们听，收音机刚才自己响了。」".to_string(),
                "收音机里先是沙沙的电流声，接着一个断断续续的英文男声穿过了海雾：Mayday, mayday, this is the northern buoy. We are drifting off the reef.".to_string(),
                "「求救信号！」林晚猛地抬起头，「方位在北边暗礁区，那里晚上根本没有渔船敢靠近！」".to_string(),
                "苏离皱着眉，把收音机音量拧大了一点，说：「信号很弱，像是用备用电池发的。你带海图了吗？」".to_string(),
                "「海图在我包里。」林晚拉开帆布包的拉链，取出一张折了四折的航海图铺在木桌上，「老船长以前教过我看这片暗礁的潮水。」".to_string(),
                "门外忽然传来一阵咳嗽声，一个披着旧蓑衣的老人提着马灯走进来，雨水顺着他的胡须往下滴。".to_string(),
                "老船长把马灯放在桌角，沉声道：「暗礁那边今晚有回流，你们这帮年轻人，看两眼图就想去救人？」".to_string(),
                "林晚直起身，认真地看着老人说：「船长，信号是从废弃的北浮标发来的，说明有人在礁石上困了不止一个小时。」".to_string(),
                "老人盯着桌上的海图看了很久，浑浊的眼睛里闪过一丝光。他伸出布满老茧的手指，在图上北边的一个红叉上点了点。".to_string(),
                "「从西水道绕过去，涨潮前只有四十分钟窗口。」老船长的声音沙哑却稳，「我开船，你们带上救生绳和信号弹。」".to_string(),
                "陈默已经背起了墙角那只旧急救包。他看了一眼窗外的雨，笑道：「看来今晚这杯热茶是喝不上了。」".to_string(),
                "「等把人救回来，我请你们喝一整壶。」林晚说着，第一个拿起了挂在墙上的手电筒。".to_string(),
                "三个人跟着老人走出灯塔，海风迎面扑来，吹得马灯里的火苗剧烈摇晃。远处的大海黑沉沉的，只有北边的天际偶尔亮起一道极淡的闪电。".to_string(),
            ],
        ),
        (
            "第二章 旧日志里的坐标".to_string(),
            vec![
                "木船劈开黑色的浪头，发动机发出吃力的轰鸣。林晚一手抓着栏杆，一手举着手电照亮船头的方向。".to_string(),
                "苏离坐在船舱里翻一本从灯塔抽屉里带出来的旧日志。纸页已经发黄发脆，上面是前任守塔人密密麻麻的钢笔字。".to_string(),
                "「你们看这里，」苏离忽然指着其中一页喊，「三年前也有一艘船在北浮标附近失联，日志上记了一个奇怪的名字，叫白鹭号。」".to_string(),
                "陈默凑过去看了一眼，不解地问：「白鹭号不是早在十年前就报废拆解了吗？」".to_string(),
                "驾驶舱里，老船长握着舵轮的手紧了一下。他没有回头，只是淡淡地说：「有些人开船，不一定用真名字。」".to_string(),
                "雨势渐渐小了，海面上升起一层薄薄的白雾。前方隐约出现了一团黑色的轮廓，像一头趴在水面休息的巨兽。".to_string(),
                "林晚关掉手电，压低声音提醒道：「前面就是暗礁群了，把灯关掉，别惊动礁石上的人。」".to_string(),
                "就在船身擦过第一块礁石的时候，头顶上方忽然亮起了一束微弱的绿光，一闪，又一闪。".to_string(),
                "「是船用信号棒！」苏离激动地站起身，「他们在那儿，真的有人在上面！」".to_string(),
                "礁石上站着一个瘦小的身影，穿着一件明显大好几号的橙色救生衣。看见我们的船，那个人拼命地挥着手臂。".to_string(),
                "老船长把船速降到最慢，熟练地贴近礁石边缘，沉声喝道：「把救生绳扔过去！接稳了再拉人！」".to_string(),
                "陈默和一声不响地跃上船头的林晚同时抓住了救生绳。雨夜里，两双手在湿滑的礁石上死死扣在了一起。".to_string(),
            ],
        ),
        (
            "第三章 风暴夜的对讲机".to_string(),
            vec![
                "被救上来的是个十七八岁的少年，浑身湿透，嘴唇冻得发紫，怀里却还死死抱着一只防水的铁盒子。".to_string(),
                "少年喝了几口热水，缓过劲来，第一句话就让船舱里所有人都安静了下来。".to_string(),
                "「我不是从那艘船上来的，」少年牙齿还在打颤，「我是坐船来给我爷爷送药，触礁之后游到浮标上的。」".to_string(),
                "苏离轻声问他：「那你怀里的铁盒子是什么？抱得这么紧。」".to_string(),
                "少年低头看了看怀里的铁盒，沉默了一会儿，小声说：「是灯塔的备用电台电池，还有一本值班记录。我在礁石上捡到的。」".to_string(),
                "林晚和陈默对视了一眼。铁盒上的封条完好无损，贴着的日期正是三年前的那个秋天。".to_string(),
                "老船长伸出手，温和却坚定地说：「孩子，把盒子给我吧。当年你爷爷就是为了去北浮标救人，才没能回来。」".to_string(),
                "船舱外，一声闷雷滚过天际。少年怔怔地看着老船长，眼泪一下子涌了出来。".to_string(),
                "「我爷爷……真的叫过一艘叫白鹭的船吗？」少年的声音轻得像耳语。".to_string(),
                "老船长把铁盒放在膝上，长长地叹了一口气。他没有立刻回答，而是先拿起毛巾，披在了少年的肩膀上。".to_string(),
                "陈默默默地把船舱里的小煤炉拨旺了一些。火光映在每个人脸上，暖得像一个遥远的承诺。".to_string(),
            ],
        ),
        (
            "第四章 天亮以后".to_string(),
            vec![
                "凌晨四点，东方泛起了一层鱼肚白。海雾散了，露出灰蓝色的平静海面，昨晚那些狰狞的礁石如今安静地立在天光下。".to_string(),
                "木船靠回青屿岛的码头时，码头上已经站满了人。镇上的医生提着医药箱跑过来，孩子们的呼喊声把清晨叫醒了。".to_string(),
                "林晚站在码头边，裹紧了风衣。苏离递给她一杯热豆浆，笑着撞了撞她的肩膀。".to_string(),
                "「昨晚谁说怕得像谍战片的？」苏离打趣地问。".to_string(),
                "林晚接过热豆浆，长长地舒了一口气：「是陈默说的。下次再有这种事，他还得第一个报名。」".to_string(),
                "不远处的堤岸上，陈默正帮老船长把缆绳一圈圈盘好。听见这话，他回过头咧嘴一笑，比了个手势。".to_string(),
                "太阳从海平面上跳了出来，金色的光铺满了整座灯塔。塔顶那盏守了一夜的老灯，慢慢地暗了下去。".to_string(),
            ],
        ),
    ]
}

fn zh_pdf_chapters() -> Vec<(String, Vec<String>)> {
    vec![
        (
            "第一章 雨夜的咖啡馆".to_string(),
            vec![
                "雨点敲打着玻璃窗，街上的霓虹在水雾里晕开成一片模糊的光。这家位于街角的老咖啡馆，到了夜里十点就只剩下两三桌客人。".to_string(),
                "林晚推开门，收起还在滴水的雨伞，径直走向最里面靠窗的位置。「你迟到了整整二十分钟。」她坐下后压低声音说。".to_string(),
                "陈默合上手里的书，有些不好意思地笑了笑：「雨太大了，打车排了四十多分钟队。不过，你要的东西我带来了。」".to_string(),
                "他从包里取出一个牛皮纸信封，轻轻放在桌面上，指尖在信封封口上敲了两下。信封很薄，上面没有写寄件人。".to_string(),
                "林晚没有马上去拿信封。她看着陈默的眼睛，认真地问：「这封信，是从哪里寄出来的？」".to_string(),
                "「本地邮戳，三天前寄出的。」陈默收回手，声音也低了下来，「但是地址栏里写的街道，二十年前就被拆掉了。」".to_string(),
                "吧台后面，一直低头擦杯子的苏离停下了手里的动作。她抬起头，目光落在那只牛皮纸信封上。".to_string(),
                "苏离端着两杯热咖啡走过来，轻轻放在桌上。「介意我坐下吗？」她微笑着问，「刚才那个英文包裹单号，我好像在别处见过。」".to_string(),
                "林晚往旁边挪了挪椅子，点头说：「坐吧。你也听到我们说的了？」".to_string(),
                "「这条街以前有一家老邮局，」苏离指了指窗外雨幕的尽头，「二十年前火灾之后，所有没寄出的信都被封存在地下仓库里。」".to_string(),
                "陈默用指尖摩挲着咖啡杯边缘，若有所思地说：「也就是说，这封信不是有人故意恶作剧，而是一直躺在一个没人知道的地方？」".to_string(),
                "窗外的雨忽然变急了，风卷着雨点打在玻璃上啪啪作响。林晚深吸一口气，终于伸出手，拆开了信封的火漆封口。".to_string(),
                "信封里只有一张对折的信纸和一把小巧的黄铜钥匙。信纸上只有一行手写的英文：The truth is kept where the clocks stop.".to_string(),
                "「时钟停摆的地方。」林晚把信纸推给陈默，「镇上只有钟楼上的钟，已经停了十年了。」".to_string(),
            ],
        ),
        (
            "第二章 停走的钟楼".to_string(),
            vec![
                "第二天清晨雨过天晴，三个人站在老城钟楼的铁门前。门上挂着一把锈迹斑斑的大锁，锁孔周围却有一圈新鲜的划痕。".to_string(),
                "苏离掏出那张咖啡馆里的信纸，在晨光下又看了一遍。「你们有没有注意到背面还有字？」她指着纸角一处极浅的压痕问。".to_string(),
                "林晚把信纸侧对着太阳，眯起眼睛辨认纸上的痕迹。「像是铅笔写字留下的印子……是一个时间，三点十七分。」".to_string(),
                "陈默已经从门卫老伯那里借来了钥匙。他回头朝她们晃了晃手里的铜钥匙，笑着说：「看来有人比我们起得更早。」".to_string(),
                "钟楼内部比想象中宽敞，旋转的石阶盘旋而上，每一级台阶上都落满了薄薄的灰尘，唯有中间一条路干净得反常。".to_string(),
                "爬到第五层平台时，林晚忽然停住了脚步。她伸手按住身后的陈默，示意他不要出声。".to_string(),
                "头顶的巨大齿轮之间，传来一阵极轻的金属碰撞声，仿佛有什么机器刚刚重新开始转动。".to_string(),
                "「不可能，」陈默仰头望着那些齿轮，喃喃自语道，「这座钟十年前就坏了，发条早就锈死了。」".to_string(),
                "黄铜钥匙在他们手中微微发烫。林晚握紧了那把钥匙，轻声说：「上去看看，答案就在钟摆后面。」".to_string(),
            ],
        ),
        (
            "第三章 信里的名字".to_string(),
            vec![
                "钟摆后面的小暗格里，放着一叠用油布包好的信件。最上面那封信的收件人，赫然写着林晚母亲的名字。".to_string(),
                "林晚的手指微微发抖。她已经五年没见过母亲了，自从那场变故之后，母亲就从家里搬去了南方的小城。".to_string(),
                "苏离没有催她，只是安静地陪她站着。过了很久，林晚才缓缓拆开信封，读出了声。".to_string(),
                "「阿晚，如果你看到这封信，说明我终于有勇气把当年的事情告诉你……」她的声音很轻，却异常清晰。".to_string(),
                "陈默靠在窗边，静静地听着。阳光透过钟楼的百叶窗照进来，在信纸上投下一道道光栅。".to_string(),
            ],
        ),
    ]
}

fn en_chapters() -> Vec<(String, Vec<String>)> {
    vec![
        (
            "Chapter 1 The Letter in the Fog".to_string(),
            vec![
                "The ferry arrived at Blackstone Pier an hour late, its brass lamps glowing dimly through the autumn fog. Clara stepped onto the wooden planks with a leather suitcase in one hand and a sealed envelope in the other.".to_string(),
                "\"You must be Miss Bennett,\" said a tall man in a grey coat. He raised his hat politely and smiled. \"I am Thomas Hale, keeper of the lighthouse. Your uncle wrote that you might come.\"".to_string(),
                "\"He wrote to me only last week,\" Clara replied, surprised. \"He said the north lamp had failed three nights in a row, and nobody in the village could explain why.\"".to_string(),
                "Mr. Hale's smile faded slightly. He glanced toward the white tower rising above the cliffs before he answered. \"The lamp works perfectly during the day,\" he said quietly. \"It only goes out when someone climbs the stairs after midnight.\"".to_string(),
                "\"That sounds like a ghost story,\" Clara laughed, though she felt a small chill along her arms.".to_string(),
                "From the steps behind the pier, a young fisherman with a lantern called out to them. \"Miss Clara, I found something on the beach this morning! You should look at it before you go up to the tower!\"".to_string(),
                "The young man ran up the wet steps and held out a small glass bottle. Inside was a rolled slip of paper, tied with a thin blue ribbon.".to_string(),
                "\"My name is Ellis,\" he said, catching his breath. \"I fish the eastern cove. Bottles do not usually wash ashore with dry paper inside them.\"".to_string(),
                "Clara gently pulled the cork from the bottle and unrolled the slip. There was a single sentence written in faded ink: Do not light the lamp until the third bell.".to_string(),
                "\"Whose handwriting is that?\" asked Mr. Hale, leaning closer.".to_string(),
                "Clara stared at the neat, slanted letters and felt her breath catch. \"It looks exactly like my uncle's,\" she whispered.".to_string(),
                "Far out at sea, the foghorn sounded once, low and mournful, as if something enormous had turned to look toward the island.".to_string(),
            ],
        ),
        (
            "Chapter 2 Three Bells".to_string(),
            vec![
                "\"The church clock has not struck three bells in twenty years,\" said Ellis. \"Its hammer broke during the great storm.\"".to_string(),
                "Captain Maren, who had been listening from the doorway of the harbor office, set down her teacup and spoke in a deep, steady voice. \"The church clock is broken, but the fog signal station above the bay still has its bells.\"".to_string(),
                "Clara turned to her uncle's old friend. \"Captain Maren, why did nobody tell me the signal station was still standing?\"".to_string(),
                "\"Because the door has been locked since your uncle's accident,\" the captain answered. \"And because I have the only key.\"".to_string(),
                "From her coat pocket she drew a heavy iron key and placed it in Clara's palm. \"Take it,\" she said. \"But do not go alone.\"".to_string(),
                "\"I will go with her,\" said Ellis immediately.".to_string(),
                "Mr. Hale nodded slowly. \"And I will climb the tower and check the lens. If the lamp flickers again, I will lower the blue flag from the gallery so you can see it from the bay.\"".to_string(),
                "They left the harbor as the afternoon tide began to turn. Gulls wheeled overhead, crying out into the grey wind, and somewhere behind the cliffs the first distant bell began to ring.".to_string(),
            ],
        ),
        (
            "Chapter 3 The Blue Flag".to_string(),
            vec![
                "The path up to the signal station wound along the cliff edge, narrow and slick with salt spray. Clara counted the steps under her breath so she would not think about the drop below.".to_string(),
                "\"There it is,\" Ellis said, pointing to a low stone building with a rusted weather vane on its roof.".to_string(),
                "The iron key turned in the lock more easily than Clara had expected. Inside, dust lay thick on the wooden benches, and a single brass bell hung above the old levers.".to_string(),
                "Clara touched the bell with her fingertips. \"Someone has polished this,\" she said in a low voice. \"Look at the brass around the rim.\"".to_string(),
                "\"Listen!\" whispered Ellis. \"That is the second bell!\"".to_string(),
                "From the far side of the bay came a clear metallic note, then another, rolling across the water toward them. It could not possibly have come from the broken church clock.".to_string(),
                "Above them, high on the white tower, the lighthouse lamp suddenly blazed into life and then went out. A tiny blue flag dropped from the gallery railing and fluttered against the grey sky.".to_string(),
                "Clara tightened her grip on her uncle's envelope. \"We know what to do now,\" she said. \"We ring the third bell together.\"".to_string(),
            ],
        ),
        (
            "Chapter 4 Morning Tide".to_string(),
            vec![
                "At dawn the fog lifted completely, revealing a sea of calm green glass and a line of fishing boats returning home safely to the harbor.".to_string(),
                "Clara sat on the steps of the lighthouse, reading her uncle's last letter by the morning light. Mr. Hale brought her a blanket and a cup of strong tea.".to_string(),
                "\"Your uncle was trying to guide the old rescue lifeboat home,\" he explained softly. \"Every third night for fifty years, the fog station bells tell the boats where the reef is safe.\"".to_string(),
                "\"Then who kept ringing the bells?\" asked Ellis, rubbing sleep from his eyes.".to_string(),
                "Clara folded the letter carefully and smiled at both of them. \"The harbor does not let go of the people who take care of it,\" she said. \"Come on, breakfast is waiting, and tonight I want you both to help me clean that brass bell.\"".to_string(),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::casting::{cast_segments, NARRATOR};
    use crate::epub::parse_epub_bytes;

    #[test]
    fn png_encoder_produces_valid_cpui_bitmap() {
        let w = 16u32;
        let h = 12u32;
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[(x * 15) as u8, (y * 20) as u8, 128, 255]);
            }
        }
        let png = encode_png_rgba(w, h, &rgba);
        let bmp = cpui::Bitmap::from_png(&png).expect("CPUI 解码自生成 PNG");
        assert_eq!(bmp.size(), (w, h));
        assert_eq!(bmp.rgba()[..4], rgba[..4]);
        assert_eq!(&bmp.rgba()[bmp.rgba().len() - 4..], &rgba[rgba.len() - 4..]);
    }

    #[test]
    fn sample_books_parse_and_have_expected_roles() {
        let dir = std::env::temp_dir().join(format!("fxr_samples_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = ensure_sample_books(&dir);
        assert_eq!(paths.len(), 3);
        assert!(paths.iter().all(|p| p.exists() && std::fs::metadata(p).unwrap().len() > 2000));

        let zh_bytes = std::fs::read(&paths[0]).unwrap();
        let zh_book = parse_epub_bytes(&zh_bytes).expect("解析中文示例 EPUB");
        assert_eq!(zh_book.title, "雨夜灯塔");
        assert_eq!(zh_book.chapters.len(), 4);
        assert!(zh_book.toc.len() >= 4);
        assert!(zh_book.cover_bytes.is_some(), "封面应存在且能被读取");
        let ch1_all: String = zh_book.chapters[0].blocks.iter().map(|b| format!("{}\n\n", b.text)).collect();
        let segs = cast_segments(&ch1_all, true);
        let speakers: std::collections::HashSet<String> = segs.iter().map(|s| s.speaker.clone()).collect();
        assert!(speakers.contains(NARRATOR));
        assert!(speakers.contains("林晚"), "第一章应识别出林晚：{speakers:?}");
        assert!(speakers.contains("陈默"), "第一章应识别出陈默：{speakers:?}");
        assert!(speakers.contains("苏离") || speakers.contains("老船长"), "第一章应识别出苏离或老船长：{speakers:?}");

        let en_book = parse_epub_bytes(&std::fs::read(&paths[2]).unwrap()).expect("解析英文示例 EPUB");
        assert_eq!(en_book.chapters.len(), 4);
        let en_all: String = en_book.chapters[0].blocks.iter().map(|b| format!("{}\n\n", b.text)).collect();
        let en_segs = cast_segments(&en_all, true);
        let en_speakers: std::collections::HashSet<String> = en_segs.iter().map(|s| s.speaker.clone()).collect();
        assert!(en_speakers.contains("Clara") || en_speakers.contains("Mr. Hale"), "英文对话应识别出说话人：{en_speakers:?}");

        let pdf_eng = crate::pdf_engine::PdfEngine::open(&paths[1]).expect("打开示例 PDF");
        assert!(pdf_eng.page_count >= 4, "PDF 至少 4 页，实际 {}", pdf_eng.page_count);
        assert!(pdf_eng.toc.len() >= 3, "PDF 应包含章节书签：{:?}", pdf_eng.toc);
        let mut pdf_mut = pdf_eng;
        assert!(pdf_mut.page_text(1).contains("林晚"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
