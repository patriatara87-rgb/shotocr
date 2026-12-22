//! OCR + terjemahan via OpenCode Free (langsung ke opencode.ai, tanpa API key).
use crate::image::{encode_png, Shot};
use base64::Engine;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const PROMPT: &str = "Kamu mesin OCR. Baca semua teks pada gambar apa adanya, pertahankan baris.\n\
Lalu terjemahkan teks itu ke bahasa Indonesia yang natural.\n\
Balas HANYA dengan format persis seperti ini, tanpa penjelasan tambahan:\n\
OCR:\n<teks asli>\n\nTERJEMAHAN:\n<terjemahan>";

/// Urutan model: Ember (gratis, cepat) dulu, lalu DeepSeek opencode free.
const MODELS: &[&str] = &[
    "oc/muse-ember-1.1-free",
    "oc/deepseek-v4.1-flash-free",
    "oc/glm-5.3-flash-free",
];

const OC_TEMPLATE: &str = include_str!("../assets/oc_template.json");

pub struct OcrOutcome {
    pub ok: bool,
    pub ocr: String,
    pub trans: String,
    pub model: String,
    pub secs: f64,
    pub error: String,
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 16
    }
    fn alnum(&mut self, n: usize) -> String {
        const A: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        (0..n).map(|_| A[(self.next() % 62) as usize] as char).collect()
    }
}

fn opencode_session() -> String {
    // ses_<12 hex berbasis waktu><14 alnum> — format session OpenCode
    static SES: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SES.get_or_init(|| {
        let ts_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let h: u64 = (!((ts_ms << 12).wrapping_add(1))) & ((1u64 << 48) - 1);
        let mut r = Lcg(ts_ms.wrapping_mul(2654435761) | 1);
        format!("ses_{:012x}{}", h, r.alnum(14))
    })
    .clone()
}

fn extract_content(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(i) = s.find("data: [DONE]") {
        s = &s[..i];
    }
    if s.starts_with("data:") {
        let mut out = String::new();
        for line in s.lines() {
            let l = line.trim();
            if let Some(p) = l.strip_prefix("data:") {
                let p = p.trim();
                if p.is_empty() || p == "[DONE]" {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(p) {
                    if let Some(ch) = v["choices"].get(0) {
                        let msg = ch.get("delta").or_else(|| ch.get("message"));
                        if let Some(msg) = msg {
                            if let Some(c) = msg.get("content").and_then(|x| x.as_str()) {
                                out.push_str(c);
                            }
                        }
                    }
                }
            }
        }
        out
    } else if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
        v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string()
    } else {
        String::new()
    }
}

fn parse_ocr_response(text: &str) -> (String, String) {
    let t = text.trim().replace("\r\n", "\n");
    let up = t.to_uppercase();
    if let Some(pos) = up.find("TERJEMAHAN") {
        let after = &t[pos + "TERJEMAHAN".len()..];
        // buang tanda ** dan ':' di depan
        let mut rest = after.trim_start_matches(|c| c == '*' || c == ' ' || c == ':');
        rest = rest.trim_start_matches(|c| c == '*' || c == ' ');
        let mut ocr = t[..pos].trim().to_string();
        // buang label OCR di awal
        let mut ocr_trim = ocr.as_str();
        loop {
            let o = ocr_trim.trim_start();
            let ou = o.to_uppercase();
            let ou2 = ou.trim_start_matches('*').trim_start();
            if ou2.starts_with("OCR") {
                let idx = o.len() - o.trim_start_matches('*').trim_start().len();
                let _ = idx;
                let body = o.trim_start_matches('*').trim_start();
                let body = &body[3..];
                ocr_trim = body.trim_start_matches(|c| c == '*' || c == ':' || c == ' ' || c == '\n');
                continue;
            }
            break;
        }
        ocr = ocr_trim.trim().to_string();
        (ocr, rest.trim().to_string())
    } else {
        (t.clone(), String::new())
    }
}

const OC_CIPHERS: &str = "TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:ECDHE-ECDSA-AES128-SHA:ECDHE-RSA-AES128-SHA:ECDHE-ECDSA-AES256-SHA:ECDHE-RSA-AES256-SHA:AES128-GCM-SHA256:AES256-GCM-SHA384:AES128-SHA:AES256-SHA";

fn oc_rt() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

fn build_oc_body(model: &str, data_url: &str) -> String {
    let tpl: serde_json::Value = serde_json::from_str(OC_TEMPLATE)
        .unwrap_or_else(|_| serde_json::json!({"system": "", "tools": []}));
    let mut sys = tpl["system"].as_str().unwrap_or("").to_string();
    let tmp = std::env::var("TEMP").unwrap_or_else(|_| "C:\\Windows\\Temp".to_string());
    let work = format!(
        "{}",
        std::env::var("LOCALAPPDATA").unwrap_or_else(|_| tmp.clone())
    );
    sys = sys.replace("C:\\opencode\\app", &work);
    sys = sys.replace("C:\\Temp\\opencode", &format!("{}\\opencode", tmp));
    let user_text = format!("{}\nJangan memanggil tool apa pun; jawab langsung dengan format itu.", PROMPT);
    serde_json::json!({
        "model": model,
        "max_tokens": 1500,
        "stream": true,
        "messages": [
            {"role": "system", "content": sys},
            {"role": "user", "content": [
                {"type": "text", "text": user_text},
                {"type": "image_url", "image_url": {"url": data_url}}
            ]}
        ],
        "tools": tpl["tools"].clone()
    })
    .to_string()
}

fn direct_inner(model: &str, data_url: &str) -> Result<String, String> {
    let sess = opencode_session();
    let body = build_oc_body(model, data_url);
    oc_rt().block_on(async move {
        let tls = wreq::tls::TlsOptions::builder().cipher_list(OC_CIPHERS).preserve_tls13_cipher_list(true).build();
        let mut builder = wreq::Client::builder()
            .emulation(wreq::Emulation::builder().tls_options(tls).build(wreq::Group::default()));
        if let Ok(e) = std::env::var("SHOTOCR_EMU") {
            use wreq_util::Emulation;
            let emu = match e.as_str() {
                "Safari26" => Emulation::Safari26,
                "Safari18_5" => Emulation::Safari18_5,
                "Firefox150" => Emulation::Firefox150,
                "Firefox144" => Emulation::Firefox144,
                "OkHttp5" => Emulation::OkHttp5,
                "OkHttp4_12" => Emulation::OkHttp4_12,
                _ => Emulation::Safari26,
            };
            builder = builder.emulation(emu);
        }
        if std::env::var("SHOTOCR_H2").is_ok() {
            builder = builder.http2_only();
        }
        let client = builder.build().map_err(|e| format!("client: {}", e))?;
        let resp = client
            .post("https://opencode.ai/inference/v1/chat/completions")
            .header("Content-Type", "application/json")
            .header("Authorization", "Bearer public")
            .header("User-Agent", "opencode/latest/2.0.26/cli")
            .header("x-opencode-client", "cli")
            .header("x-opencode-session", &sess)
            .header("x-opencode-session-id", &sess)
            .header("x-session-affinity", &sess)
            .header("x-session-id", &sess)
            .header("x-opencode-project", "global")
            .header("Accept", "text/event-stream")
            .header("accept-encoding", "zstd,gzip,deflate,br")
            .body(body)
            .send()
            .await
            .map_err(|e| format!("request: {}", e))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| format!("read: {}", e))?;
        if status != 200 {
            let snip: String = text.chars().take(150).collect();
            return Err(format!("HTTP {} {}", status, snip));
        }
        let content = extract_content(&text);
        if content.trim().is_empty() {
            Err("jawaban kosong".into())
        } else {
            Ok(content)
        }
    })
}


pub fn fp_fetch(url: &str) -> Result<String, String> {
    let sess = opencode_session();
    oc_rt().block_on(async move {
        let tls = wreq::tls::TlsOptions::builder().cipher_list(OC_CIPHERS).preserve_tls13_cipher_list(true).build();
        let client = wreq::Client::builder()
            .emulation(wreq::Emulation::builder().tls_options(tls).build(wreq::Group::default()))
            .build()
            .map_err(|e| format!("client: {}", e))?;
        let resp = client
            .get(url)
            .header("User-Agent", "opencode/latest/2.0.26/cli")
            .header("x-opencode-client", "cli")
            .header("x-opencode-session", &sess)
            .header("x-opencode-session-id", &sess)
            .header("x-session-affinity", &sess)
            .header("x-session-id", &sess)
            .header("x-opencode-project", "global")
            .send()
            .await
            .map_err(|e| format!("request: {}", e))?;
        let st = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| format!("read: {}", e))?;
        Ok(format!("STATUS {}\n{}", st, text))
    })
}

fn try_direct_opencode(model: &str, data_url: &str) -> Result<String, String> {
    direct_inner(model, data_url)
}

pub fn run_ocr(shot: &Shot) -> OcrOutcome {
    let t0 = Instant::now();
    let png = match encode_png(shot) {
        Some(p) => p,
        None => {
            return OcrOutcome {
                ok: false,
                ocr: String::new(),
                trans: String::new(),
                model: String::new(),
                secs: 0.0,
                error: "gagal encode PNG".into(),
            }
        }
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let data_url = format!("data:image/png;base64,{}", b64);
    let mut errors: Vec<String> = Vec::new();
    for model in MODELS {
        let m = model.strip_prefix("oc/").unwrap_or(model);
        match direct_inner(m, &data_url) {
            Ok(text) => {
                let (ocr, trans) = parse_ocr_response(&text);
                if ocr.trim().is_empty() && trans.trim().is_empty() {
                    errors.push(format!("{}: jawaban kosong", model));
                    continue;
                }
                return OcrOutcome {
                    ok: true,
                    ocr,
                    trans,
                    model: model.to_string(),
                    secs: t0.elapsed().as_secs_f64(),
                    error: String::new(),
                };
            }
            Err(e) => errors.push(format!("{}: {}", model, e)),
        }
    }
    OcrOutcome {
        ok: false,
        ocr: String::new(),
        trans: String::new(),
        model: String::new(),
        secs: t0.elapsed().as_secs_f64(),
        error: errors.join(" | "),
    }
}
