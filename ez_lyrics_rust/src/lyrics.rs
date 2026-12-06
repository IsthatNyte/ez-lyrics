use crate::state::{
    load_user_config, LetterTiming, LyricLine, RecentSong, SharedState, Syllable,
};
use base64::Engine;
use regex::Regex;
use reqwest::Client;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

fn http_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .pool_max_idle_per_host(12)
            .timeout(Duration::from_secs(4))
            .user_agent("EZLyrics/3.2 (Rust-Native; SpicyLyrics-Compatible)")
            .build()
            .unwrap()
    })
}

fn clean_query(s: &str) -> String {
    static PAREN_RE: OnceLock<Regex> = OnceLock::new();
    let re = PAREN_RE.get_or_init(|| Regex::new(r"[\(\[\{].*?[\)\]\}]").unwrap());
    re.replace_all(s, "").replace('#', "").trim().to_string()
}

fn parse_ttml_time(s: &str) -> f64 {
    let t = s.trim();
    if t.is_empty() {
        return 0.0;
    }
    if let Some(ms) = t.strip_suffix("ms") {
        return (ms.parse::<f64>().unwrap_or(0.0) / 1000.0 * 1000.0).round() / 1000.0;
    }
    let t = t.strip_suffix('s').unwrap_or(t);
    let parts: Vec<&str> = t.split(':').collect();
    let sec = match parts.len() {
        3 => {
            parts[0].parse::<f64>().unwrap_or(0.0) * 3600.0
                + parts[1].parse::<f64>().unwrap_or(0.0) * 60.0
                + parts[2].parse::<f64>().unwrap_or(0.0)
        }
        2 => {
            parts[0].parse::<f64>().unwrap_or(0.0) * 60.0 + parts[1].parse::<f64>().unwrap_or(0.0)
        }
        _ => t.parse::<f64>().unwrap_or(0.0),
    };
    (sec * 1000.0).round() / 1000.0
}

fn parse_ttml_to_spicy(xml: &str) -> Vec<LyricLine> {
    static P_RE: OnceLock<Regex> = OnceLock::new();
    static SPAN_RE: OnceLock<Regex> = OnceLock::new();
    static BG_RE: OnceLock<Regex> = OnceLock::new();
    static ATTR_BEGIN: OnceLock<Regex> = OnceLock::new();
    static ATTR_END: OnceLock<Regex> = OnceLock::new();
    static ATTR_AGENT: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();

    let p_re = P_RE.get_or_init(|| Regex::new(r"(?s)<p\b([^>]*)>(.*?)</p>").unwrap());
    let span_re = SPAN_RE.get_or_init(|| Regex::new(r"<span\b([^>]*)>([^<]*)</span>(\s*)").unwrap());
    let bg_re = BG_RE.get_or_init(|| {
        Regex::new(r#"(?s)<span\b[^>]*\b(?:ttm:role|role)="x-bg"[^>]*>(.*?)</span>(?:\s*</span>)*"#)
            .unwrap()
    });
    let b_re = ATTR_BEGIN.get_or_init(|| Regex::new(r#"begin="([^"]+)""#).unwrap());
    let e_re = ATTR_END.get_or_init(|| Regex::new(r#"end="([^"]+)""#).unwrap());
    let a_re = ATTR_AGENT.get_or_init(|| Regex::new(r#"ttm:agent="([^"]+)""#).unwrap());
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());

    let word_mode = xml.contains(r#"itunes:timing="word""#);
    let mut lines = Vec::new();

    for cap in p_re.captures_iter(xml) {
        let attrs = &cap[1];
        let inner = &cap[2];
        let start_t = b_re
            .captures(attrs)
            .map(|c| parse_ttml_time(&c[1]))
            .unwrap_or(0.0);
        let end_t = e_re
            .captures(attrs)
            .map(|c| parse_ttml_time(&c[1]))
            .unwrap_or(start_t + 4.0);
        let opposite = a_re
            .captures(attrs)
            .map(|c| c[1].ne("v1") && c[1].ne("v1000"))
            .unwrap_or(false);

        let mut bg_syls = Vec::new();
        let lead_html = if let Some(bg_cap) = bg_re.captures(inner) {
            let bg_inner = &bg_cap[1];
            for sc in span_re.captures_iter(bg_inner) {
                if sc[1].contains("role=") {
                    continue;
                }
                let txt = sc[2].trim().trim_matches(|c| c == '(' || c == ')');
                if !txt.is_empty() {
                    let st = b_re.captures(&sc[1]).map(|c| parse_ttml_time(&c[1])).unwrap_or(start_t);
                    let et = e_re.captures(&sc[1]).map(|c| parse_ttml_time(&c[1])).unwrap_or(end_t);
                    let is_end = sc[2].ends_with(' ') || !sc[3].is_empty() || word_mode;
                    bg_syls.push(Syllable {
                        text: txt.to_string(),
                        start_time: st,
                        end_time: et.max(st + 0.04),
                        is_part_of_word: !is_end,
                        letters: None,
                    });
                }
            }
            bg_re.replace(inner, "").to_string()
        } else {
            inner.to_string()
        };

        let mut lead_syls = Vec::new();
        for sc in span_re.captures_iter(&lead_html) {
            if sc[1].contains("role=") {
                continue;
            }
            let txt = sc[2].trim();
            if !txt.is_empty() {
                let st = b_re.captures(&sc[1]).map(|c| parse_ttml_time(&c[1])).unwrap_or(start_t);
                let et = e_re.captures(&sc[1]).map(|c| parse_ttml_time(&c[1])).unwrap_or(end_t);
                let is_end = sc[2].ends_with(' ') || !sc[3].is_empty() || word_mode;
                lead_syls.push(Syllable {
                    text: txt.to_string(),
                    start_time: st,
                    end_time: et.max(st + 0.04),
                    is_part_of_word: !is_end,
                    letters: None,
                });
            }
        }
        if let Some(last) = lead_syls.last_mut() {
            last.is_part_of_word = false;
        }
        if let Some(last) = bg_syls.last_mut() {
            last.is_part_of_word = false;
        }

        let mut full_text = String::new();
        for s in &lead_syls {
            full_text.push_str(&s.text);
            if !s.is_part_of_word {
                full_text.push(' ');
            }
        }
        let full_text = if full_text.trim().is_empty() {
            tag_re.replace_all(&lead_html, "").trim().to_string()
        } else {
            full_text.trim().to_string()
        };

        let mut bg_text = String::new();
        for s in &bg_syls {
            bg_text.push_str(&s.text);
            if !s.is_part_of_word {
                bg_text.push(' ');
            }
        }
        let bg_text = bg_text.trim();
        let combined = if !bg_text.is_empty() {
            format!("{} ({})", full_text, bg_text).trim().to_string()
        } else {
            full_text
        };

        if !combined.is_empty() {
            lines.push(LyricLine {
                time: start_t,
                end_time: end_t.max(start_t + 0.4),
                text: combined,
                opposite_aligned: opposite,
                syllables: lead_syls,
                background: bg_syls,
                is_interlude: None,
                is_static: None,
                lyric_type: Some("Syllable".to_string()),
                rom: None,
                trans: None,
            });
        }
    }
    lines
}

fn parse_spicy_syl_array(arr: &[Value]) -> Vec<Syllable> {
    let mut out = Vec::new();
    for s in arr {
        let txt = s.get("Text").and_then(|v| v.as_str()).unwrap_or("").trim();
        if txt.is_empty() {
            continue;
        }
        let st = s.get("StartTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let et = s.get("EndTime").and_then(|v| v.as_f64()).unwrap_or(st + 0.15).max(st + 0.04);
        let is_part = s.get("IsPartOfWord").and_then(|v| v.as_bool()).unwrap_or(false);
        let letters = s.get("Letters").and_then(|v| v.as_array()).map(|larr| {
            larr.iter()
                .filter_map(|lt| {
                    let ltxt = lt.get("Text")?.as_str()?;
                    let lst = lt.get("StartTime").and_then(|v| v.as_f64()).unwrap_or(st);
                    let let_t = lt.get("EndTime").and_then(|v| v.as_f64()).unwrap_or(et).max(lst + 0.03);
                    Some(LetterTiming {
                        text: ltxt.to_string(),
                        start_time: lst,
                        end_time: let_t,
                    })
                })
                .collect::<Vec<_>>()
        });
        out.push(Syllable {
            text: txt.to_string(),
            start_time: st,
            end_time: et,
            is_part_of_word: is_part,
            letters: letters.filter(|v| !v.is_empty()),
        });
    }
    out
}

fn convert_spicy_body(mut body: &Value) -> Vec<LyricLine> {
    if let Some(b) = body.get("Body") {
        if b.is_object() {
            body = b;
        }
    }
    if let Some(ttml) = body.get("ttml").or_else(|| body.get("TTML")).and_then(|v| v.as_str()) {
        if ttml.contains("<p") {
            return parse_ttml_to_spicy(ttml);
        }
    }
    let ltype = body.get("Type").and_then(|v| v.as_str()).unwrap_or("");
    let Some(content) = body.get("Content").or_else(|| body.get("Lyrics")).and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if ltype == "Syllable" || (ltype.is_empty() && content.first().and_then(|x| x.get("Lead")).is_some()) {
        for item in content {
            let itype = item.get("Type").and_then(|v| v.as_str()).unwrap_or("");
            if itype == "MusicalInterlude" || item.get("IsInterlude").and_then(|v| v.as_bool()).unwrap_or(false) {
                let st = item.get("StartTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let et = item.get("EndTime").and_then(|v| v.as_f64()).unwrap_or(st + 3.5);
                lines.push(LyricLine {
                    time: st,
                    end_time: et.max(st + 1.0),
                    text: "• • •".to_string(),
                    opposite_aligned: item.get("OppositeAligned").and_then(|v| v.as_bool()).unwrap_or(false),
                    syllables: Vec::new(),
                    background: Vec::new(),
                    is_interlude: Some(true),
                    is_static: None,
                    lyric_type: Some("Syllable".to_string()),
                    rom: None,
                    trans: None,
                });
                continue;
            }
            let lead = item.get("Lead");
            let syls = lead
                .and_then(|l| l.get("Syllables"))
                .or_else(|| item.get("Syllables"))
                .and_then(|v| v.as_array())
                .map(|a| parse_spicy_syl_array(a))
                .unwrap_or_default();

            let mut bg_syls = Vec::new();
            if let Some(bg_arr) = item.get("Background").and_then(|v| v.as_array()) {
                for g in bg_arr {
                    if let Some(sub) = g.get("Syllables").and_then(|v| v.as_array()) {
                        bg_syls.extend(parse_spicy_syl_array(sub));
                    } else if g.get("Text").is_some() {
                        bg_syls.extend(parse_spicy_syl_array(std::slice::from_ref(g)));
                    }
                }
            }

            let st = lead
                .and_then(|l| l.get("StartTime"))
                .or_else(|| item.get("StartTime"))
                .and_then(|v| v.as_f64())
                .unwrap_or_else(|| syls.first().map(|s| s.start_time).unwrap_or(0.0));
            let et = lead
                .and_then(|l| l.get("EndTime"))
                .or_else(|| item.get("EndTime"))
                .and_then(|v| v.as_f64())
                .unwrap_or_else(|| syls.last().map(|s| s.end_time).unwrap_or(st + 4.0));

            let mut text = String::new();
            for s in &syls {
                text.push_str(&s.text);
                if !s.is_part_of_word {
                    text.push(' ');
                }
            }
            let text = text.trim().to_string();
            if !text.is_empty() || !bg_syls.is_empty() {
                lines.push(LyricLine {
                    time: st,
                    end_time: et.max(st + 0.4),
                    text,
                    opposite_aligned: item.get("OppositeAligned").and_then(|v| v.as_bool()).unwrap_or(false),
                    syllables: syls,
                    background: bg_syls,
                    is_interlude: None,
                    is_static: None,
                    lyric_type: Some("Syllable".to_string()),
                    rom: item.get("Romanized").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    trans: item.get("Translation").and_then(|v| v.as_str()).map(|s| s.to_string()),
                });
            }
        }
    } else if ltype == "Line" {
        for item in content {
            let txt = item.get("Text").and_then(|v| v.as_str()).unwrap_or("").trim();
            if txt.is_empty() {
                continue;
            }
            let st = item.get("StartTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let et = item.get("EndTime").and_then(|v| v.as_f64()).unwrap_or(st + 4.0);
            lines.push(LyricLine {
                time: st,
                end_time: et.max(st + 0.4),
                text: txt.to_string(),
                opposite_aligned: item.get("OppositeAligned").and_then(|v| v.as_bool()).unwrap_or(false),
                syllables: Vec::new(),
                background: Vec::new(),
                is_interlude: None,
                is_static: None,
                lyric_type: Some("Line".to_string()),
                rom: item.get("Romanized").and_then(|v| v.as_str()).map(|s| s.to_string()),
                trans: item.get("Translation").and_then(|v| v.as_str()).map(|s| s.to_string()),
            });
        }
    } else if ltype == "Static" {
        for (i, item) in content.iter().enumerate() {
            let txt = item.get("Text").and_then(|v| v.as_str()).or_else(|| item.as_str()).unwrap_or("").trim();
            if !txt.is_empty() {
                lines.push(LyricLine {
                    time: i as f64 * 3.0,
                    end_time: (i + 1) as f64 * 3.0,
                    text: txt.to_string(),
                    opposite_aligned: false,
                    syllables: Vec::new(),
                    background: Vec::new(),
                    is_interlude: None,
                    is_static: Some(true),
                    lyric_type: Some("Static".to_string()),
                    rom: None,
                    trans: None,
                });
            }
        }
    }
    lines
}

fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    static LRC_RE: OnceLock<Regex> = OnceLock::new();
    let re = LRC_RE.get_or_init(|| Regex::new(r"\[(\d{2}):(\d{2})\.(\d{2,3})\](.*)").unwrap());
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        if let Some(cap) = re.captures(raw.trim()) {
            let mins = cap[1].parse::<f64>().unwrap_or(0.0);
            let secs = cap[2].parse::<f64>().unwrap_or(0.0);
            let ms_str = &cap[3];
            let ms = ms_str.parse::<f64>().unwrap_or(0.0) * if ms_str.len() == 2 { 10.0 } else { 1.0 };
            let t = ((mins * 60.0 + secs + ms / 1000.0) * 100.0).round() / 100.0;
            let txt = cap[4].trim();
            if !txt.is_empty() {
                lines.push(LyricLine {
                    time: t,
                    end_time: t + 3.5,
                    text: txt.to_string(),
                    opposite_aligned: false,
                    syllables: Vec::new(),
                    background: Vec::new(),
                    is_interlude: None,
                    is_static: None,
                    lyric_type: Some("Line".to_string()),
                    rom: None,
                    trans: None,
                });
            }
        }
    }
    for i in 0..lines.len() {
        if i + 1 < lines.len() {
            lines[i].end_time = (lines[i + 1].time - 0.08).max(lines[i].time + 0.4);
        }
    }
    lines
}

fn insert_interludes(lines: Vec<LyricLine>, dur_sec: f64) -> Vec<LyricLine> {
    if lines.is_empty() {
        return lines;
    }
    let mut res = Vec::with_capacity(lines.len() + 4);
    if lines[0].time > 3.2 && !lines[0].is_interlude.unwrap_or(false) {
        res.push(LyricLine {
            time: 0.0,
            end_time: (lines[0].time - 0.15).max(1.0),
            text: "• • •".to_string(),
            opposite_aligned: false,
            syllables: Vec::new(),
            background: Vec::new(),
            is_interlude: Some(true),
            is_static: None,
            lyric_type: None,
            rom: None,
            trans: None,
        });
    }
    for i in 0..lines.len() {
        let cur = lines[i].clone();
        res.push(cur.clone());
        if i + 1 < lines.len() {
            let gap = lines[i + 1].time - cur.end_time;
            if gap > 3.5 && !cur.is_interlude.unwrap_or(false) && !lines[i + 1].is_interlude.unwrap_or(false) {
                res.push(LyricLine {
                    time: cur.end_time + 0.1,
                    end_time: lines[i + 1].time - 0.15,
                    text: "• • •".to_string(),
                    opposite_aligned: cur.opposite_aligned,
                    syllables: Vec::new(),
                    background: Vec::new(),
                    is_interlude: Some(true),
                    is_static: None,
                    lyric_type: None,
                    rom: None,
                    trans: None,
                });
            }
        }
    }
    if let Some(last) = lines.last() {
        if dur_sec > last.end_time + 3.5 && !last.is_interlude.unwrap_or(false) {
            res.push(LyricLine {
                time: last.end_time + 0.1,
                end_time: dur_sec,
                text: "• • •".to_string(),
                opposite_aligned: last.opposite_aligned,
                syllables: Vec::new(),
                background: Vec::new(),
                is_interlude: Some(true),
                is_static: None,
                lyric_type: None,
                rom: None,
                trans: None,
            });
        }
    }
    res
}

async fn fetch_spicy_api(artist: &str, title: &str, dur_sec: f64, track_id: &str) -> Vec<LyricLine> {
    let cfg = load_user_config();
    let api_key = cfg
        .get("spicy_api_key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let client = http_client();
    if !track_id.is_empty() && track_id.len() >= 10 {
        for url in [
            format!("https://api.spicylyrics.org/v1/lyrics/{}", track_id),
            format!("https://api.spicylyrics.org/lyrics/{}", track_id),
        ] {
            let mut req = client.get(&url);
            if !api_key.is_empty() {
                req = req.header("Authorization", format!("Bearer {}", api_key))
                    .header("X-API-Key", &api_key);
            }
            if let Ok(resp) = req.send().await {
                if resp.status().is_success() {
                    if let Ok(json) = resp.json::<Value>().await {
                        let parsed = convert_spicy_body(&json);
                        if !parsed.is_empty() {
                            return parsed;
                        }
                    }
                }
            }
        }
    }

    if !api_key.is_empty() {
        let mut params = vec![
            ("title", title.to_string()),
            ("artist", artist.to_string()),
            ("limit", "5".to_string()),
        ];
        if dur_sec > 10.0 {
            params.push(("duration", format!("{:.2}", dur_sec)));
        }
        if let Ok(resp) = client
            .get("https://api.spicylyrics.org/v1/tracks/search")
            .query(&params)
            .header("Authorization", format!("Bearer {}", api_key))
            .header("X-API-Key", &api_key)
            .send()
            .await
        {
            if let Ok(json) = resp.json::<Value>().await {
                if let Some(results) = json.pointer("/Body/results").and_then(|v| v.as_array()) {
                    if let Some(tid) = results.first().and_then(|r| r.get("id")).and_then(|v| v.as_str()) {
                        if let Ok(r2) = client
                            .get(format!("https://api.spicylyrics.org/v1/lyrics/{}", tid))
                            .header("Authorization", format!("Bearer {}", api_key))
                            .header("X-API-Key", &api_key)
                            .send()
                            .await
                        {
                            if let Ok(j2) = r2.json::<Value>().await {
                                let parsed = convert_spicy_body(&j2);
                                if !parsed.is_empty() {
                                    return parsed;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Vec::new()
}

async fn fetch_boidu_ttml(artist: &str, title: &str, dur_sec: f64, album: &str) -> Vec<LyricLine> {
    let ct = clean_query(title);
    let ca = clean_query(artist);
    let ca_short = ca.split(',').next().unwrap_or(&ca).trim().to_string();
    let client = http_client();

    let candidates = [
        vec![("s", ct.clone()), ("a", ca.clone()), ("al", album.to_string()), ("d", format!("{}", dur_sec.round() as i64))],
        vec![("s", ct.clone()), ("a", ca)],
        vec![("s", ct), ("a", ca_short)],
    ];

    for c in candidates {
        let params: Vec<(&str, String)> = c.into_iter().filter(|(_, v)| !v.is_empty() && v != "0").collect();
        if let Ok(resp) = client.get("https://lyrics-api.boidu.dev/getLyrics").query(&params).send().await {
            if resp.status().is_success() {
                if let Ok(json) = resp.json::<Value>().await {
                    if let Some(ttml) = json.get("ttml").and_then(|v| v.as_str()) {
                        if ttml.contains("<p") {
                            let parsed = parse_ttml_to_spicy(ttml);
                            if parsed.len() >= 3 {
                                return parsed;
                            }
                        }
                    }
                }
            }
        }
    }
    Vec::new()
}

fn norm_match(s: &str) -> String {
    clean_query(s)
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

async fn fetch_lrclib(artist: &str, title: &str, dur_sec: f64) -> Vec<LyricLine> {
    let client = http_client();
    let ct = clean_query(title);
    let ca = artist.split(',').next().unwrap_or(artist).trim();
    let norm_t = norm_match(&ct);
    let norm_a = norm_match(ca);

    if !ca.is_empty() {
        let mut params = vec![("artist_name", ca.to_string()), ("track_name", ct.clone())];
        if dur_sec > 10.0 {
            params.push(("duration", format!("{}", dur_sec as i64)));
        }
        if let Ok(resp) = client.get("https://lrclib.net/api/get").query(&params).send().await {
            if resp.status().is_success() {
                if let Ok(json) = resp.json::<Value>().await {
                    if let Some(synced) = json.get("syncedLyrics").and_then(|v| v.as_str()) {
                        let parsed = parse_lrc(synced);
                        if !parsed.is_empty() {
                            return parsed;
                        }
                    }
                }
            }
        }
    }

    let q = if !ca.is_empty() { format!("{} {}", ct, ca) } else { ct.clone() };
    if let Ok(resp) = client.get("https://lrclib.net/api/search").query(&[("q", q)]).send().await {
        if resp.status().is_success() {
            if let Ok(items) = resp.json::<Vec<Value>>().await {
                for it in items {
                    let it_t = norm_match(it.get("trackName").and_then(|v| v.as_str()).unwrap_or(""));
                    let it_a = norm_match(it.get("artistName").and_then(|v| v.as_str()).unwrap_or(""));
                    let it_dur = it.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);

                    let title_ok = !norm_t.is_empty() && (it_t.contains(&norm_t) || norm_t.contains(&it_t));
                    let artist_ok = norm_a.is_empty() || it_a.contains(&norm_a) || norm_a.contains(&it_a);
                    let dur_ok = dur_sec <= 10.0 || it_dur <= 10.0 || (it_dur - dur_sec).abs() <= 15.0;

                    if title_ok && artist_ok && dur_ok {
                        if let Some(synced) = it.get("syncedLyrics").and_then(|v| v.as_str()) {
                            let parsed = parse_lrc(synced);
                            if !parsed.is_empty() {
                                return parsed;
                            }
                        }
                    }
                }
            }
        }
    }
    Vec::new()
}

async fn fetch_cover_and_color(artist: &str, title: &str) -> (String, String) {
    let client = http_client();
    let q = format!("{} {}", clean_query(title), artist.split(',').next().unwrap_or(artist).trim());
    let mut best_url = String::new();

    if let Ok(resp) = client
        .get("https://itunes.apple.com/search")
        .query(&[("term", q.as_str()), ("entity", "song"), ("limit", "3")])
        .send()
        .await
    {
        if let Ok(json) = resp.json::<Value>().await {
            if let Some(url) = json
                .pointer("/results/0/artworkUrl100")
                .and_then(|v| v.as_str())
            {
                best_url = url.replace("100x100bb", "600x600bb");
            }
        }
    }

    if best_url.is_empty() {
        if let Ok(resp) = client
            .get("https://api.deezer.com/search")
            .query(&[("q", q.as_str())])
            .send()
            .await
        {
            if let Ok(json) = resp.json::<Value>().await {
                if let Some(url) = json.pointer("/data/0/album/cover_xl").and_then(|v| v.as_str()) {
                    best_url = url.to_string();
                }
            }
        }
    }

    if best_url.is_empty() {
        return (String::new(), "#ffffff".to_string());
    }

    if let Ok(resp) = client.get(&best_url).send().await {
        if let Ok(bytes) = resp.bytes().await {
            let dom = extract_dominant_color(&bytes);
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return (format!("data:image/jpeg;base64,{}", b64), dom);
        }
    }
    (best_url, "#ffffff".to_string())
}

fn extract_dominant_color(bytes: &[u8]) -> String {
    if let Ok(img) = image::load_from_memory(bytes) {
        let small = img.thumbnail(32, 32).to_rgb8();
        let (mut best_r, mut best_g, mut best_b) = (255u8, 255u8, 255u8);
        let mut best_score = 0.0f32;
        for p in small.pixels() {
            let (r, g, b) = (p[0], p[1], p[2]);
            let max_c = r.max(g).max(b) as f32;
            let min_c = r.min(g).min(b) as f32;
            let sat = if max_c > 0.0 { (max_c - min_c) / max_c } else { 0.0 };
            let lum = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0;
            if lum > 0.18 && lum < 0.88 {
                let score = sat * 2.0 + (1.0 - (lum - 0.55).abs());
                if score > best_score {
                    best_score = score;
                    best_r = r;
                    best_g = g;
                    best_b = b;
                }
            }
        }
        return format!("#{:02x}{:02x}{:02x}", best_r, best_g, best_b);
    }
    "#ffffff".to_string()
}

pub async fn load_track_data(
    state: SharedState,
    artist: String,
    title: String,
    dur_sec: f64,
    album: String,
) {
    let cache_key = format!("{}::{}", artist.trim().to_lowercase(), title.trim().to_lowercase());
    let (cached_lyrics, cached_cover, track_id) = {
        let st = state.lock().unwrap();
        (
            st.lyrics_cache.get(&cache_key).cloned(),
            st.cover_cache.get(&cache_key).cloned(),
            st.current_track_id.clone(),
        )
    };

    let (cover_res, lyrics_res) = tokio::join!(
        async {
            if let Some(c) = cached_cover {
                c
            } else {
                fetch_cover_and_color(&artist, &title).await
            }
        },
        async {
            if let Some(l) = cached_lyrics {
                l
            } else {
                let (spicy, boidu, lrc) = tokio::join!(
                    fetch_spicy_api(&artist, &title, dur_sec, &track_id),
                    fetch_boidu_ttml(&artist, &title, dur_sec, &album),
                    fetch_lrclib(&artist, &title, dur_sec),
                );
                let picked = if !spicy.is_empty() {
                    spicy
                } else if !boidu.is_empty() {
                    boidu
                } else {
                    lrc
                };
                insert_interludes(picked, dur_sec)
            }
        }
    );

    let mut st = state.lock().unwrap();
    // Only apply if track hasn't changed while fetching
    if st.current_track == title && st.current_artist == artist {
        st.album_cover = cover_res.0.clone();
        st.dominant_color = cover_res.1.clone();
        st.lyrics = lyrics_res.clone();
        st.version += 1;

        if !cover_res.0.is_empty() {
            if st.cover_cache.len() >= 128 {
                if let Some(k) = st.cover_cache.keys().next().cloned() {
                    st.cover_cache.remove(&k);
                }
            }
            st.cover_cache.insert(cache_key.clone(), cover_res.clone());
        }
        if !lyrics_res.is_empty() {
            if st.lyrics_cache.len() >= 128 {
                if let Some(k) = st.lyrics_cache.keys().next().cloned() {
                    st.lyrics_cache.remove(&k);
                }
            }
            st.lyrics_cache.insert(cache_key, lyrics_res);
        }

        // Update recent songs
        st.recent_songs.retain(|r| !(r.title == title && r.artist == artist));
        st.recent_songs.insert(
            0,
            RecentSong {
                title,
                artist,
                cover: cover_res.0,
                uri: String::new(),
            },
        );
        st.recent_songs.truncate(12);
    }
}
