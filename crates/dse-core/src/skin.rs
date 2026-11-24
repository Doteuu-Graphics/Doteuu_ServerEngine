//! 스킨 파일 검증과 외부 응답 해석 (M2.5-3, D-033)
//!
//! 스킨 PNG는 사용자나 제3자가 준 **신뢰할 수 없는 파일**이다. 크기·형식·체크섬을 검사하고,
//! 이미지에 필요한 청크만 남겨 다시 만든다. 메타데이터와 애니메이션, 파일 뒤에 붙은 데이터는 버린다.

use serde::{Deserialize, Serialize};

use crate::{CoreError, CoreResult};

/// 스킨 파일 최대 크기
pub const MAX_SKIN_BYTES: usize = 64 * 1024;
const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const SKIN_WIDTH: u32 = 64;
const MIN_TEXTURE_ID: usize = 32;
const MAX_TEXTURE_ID: usize = 64;
const TEXTURE_HOST_PATHS: [&str; 2] = [
    "https://textures.minecraft.net/texture/",
    "http://textures.minecraft.net/texture/",
];

/// 팔 굵기
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkinModel {
    /// 4픽셀 팔
    #[default]
    Classic,
    /// 3픽셀 팔
    Slim,
}

fn bad(message: &str) -> CoreError {
    CoreError::InvalidInput(format!("invalid skin: {message}"))
}

/// 스킨 PNG를 검사하고 이미지 청크만 남긴 새 파일을 돌려준다.
pub fn sanitize_png(bytes: &[u8]) -> CoreResult<Vec<u8>> {
    if bytes.len() > MAX_SKIN_BYTES {
        return Err(bad("file is too large"));
    }
    if bytes.len() < SIGNATURE.len() || &bytes[..SIGNATURE.len()] != SIGNATURE {
        return Err(bad("not a PNG file"));
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(SIGNATURE);
    let mut at = SIGNATURE.len();
    let mut first = true;
    let mut palette_needed = false;
    let mut has_palette = false;
    let mut has_data = false;
    loop {
        let header = bytes.get(at..at + 8).ok_or_else(|| bad("truncated file"))?;
        let length = u32::from_be_bytes(header[..4].try_into().expect("4 bytes")) as usize;
        let kind: [u8; 4] = header[4..8].try_into().expect("4 bytes");
        let data_end = (at + 8).checked_add(length).ok_or_else(|| bad("truncated file"))?;
        let chunk_end = data_end.checked_add(4).ok_or_else(|| bad("truncated file"))?;
        let chunk = bytes.get(at..chunk_end).ok_or_else(|| bad("truncated file"))?;
        let stored = u32::from_be_bytes(chunk[8 + length..].try_into().expect("4 bytes"));
        if crc32fast::hash(&chunk[4..8 + length]) != stored {
            return Err(bad("damaged file"));
        }
        let data = &chunk[8..8 + length];

        if first {
            if &kind != b"IHDR" {
                return Err(bad("missing header"));
            }
            palette_needed = check_header(data)?;
            first = false;
            out.extend_from_slice(chunk);
        } else {
            match &kind {
                b"IHDR" => return Err(bad("duplicate header")),
                b"PLTE" => {
                    if has_palette || has_data {
                        return Err(bad("misplaced palette"));
                    }
                    has_palette = true;
                    out.extend_from_slice(chunk);
                }
                b"tRNS" => {
                    if has_data {
                        return Err(bad("misplaced transparency"));
                    }
                    out.extend_from_slice(chunk);
                }
                b"IDAT" => {
                    if palette_needed && !has_palette {
                        return Err(bad("missing palette"));
                    }
                    has_data = true;
                    out.extend_from_slice(chunk);
                }
                b"IEND" => {
                    if !has_data {
                        return Err(bad("no image data"));
                    }
                    out.extend_from_slice(chunk);
                    return Ok(out);
                }
                // 첫 글자가 대문자인 청크는 필수 청크다. 모르면 이미지를 해석할 수 없다.
                other if other[0].is_ascii_uppercase() => return Err(bad("unsupported PNG feature")),
                _ => {}
            }
        }
        at = chunk_end;
    }
}

/// 64×64 또는 64×32만 받는다. 팔레트가 필요한 형식이면 true.
fn check_header(data: &[u8]) -> CoreResult<bool> {
    if data.len() != 13 {
        return Err(bad("invalid header"));
    }
    let width = u32::from_be_bytes(data[..4].try_into().expect("4 bytes"));
    let height = u32::from_be_bytes(data[4..8].try_into().expect("4 bytes"));
    if width != SKIN_WIDTH || !(height == 64 || height == 32) {
        return Err(bad("size must be 64x64 or 64x32"));
    }
    let (depth, color) = (data[8], data[9]);
    let supported = match color {
        3 => matches!(depth, 1 | 2 | 4 | 8),
        0 | 2 | 4 | 6 => depth == 8,
        _ => false,
    };
    if !supported || data[10] != 0 || data[11] != 0 || data[12] > 1 {
        return Err(bad("unsupported PNG format"));
    }
    Ok(color == 3)
}

/// 화면이 바뀐 스킨을 알아보는 값
pub fn skin_version(bytes: &[u8]) -> String {
    format!("{:08x}", crc32fast::hash(bytes))
}

/// GeyserMC Global API의 변환 스킨
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertedSkin {
    pub texture_id: String,
    pub model: SkinModel,
}

#[derive(Deserialize)]
struct RawConvertedSkin {
    #[serde(default)]
    texture_id: Option<String>,
    #[serde(default)]
    is_steve: Option<bool>,
}

/// `GET /v2/skin/{xuid}` 응답. 스킨이 없으면 빈 객체가 온다.
pub fn parse_converted_skin(body: &[u8]) -> CoreResult<Option<ConvertedSkin>> {
    let raw: RawConvertedSkin = serde_json::from_slice(body)
        .map_err(|_| CoreError::Network("unexpected skin service response".into()))?;
    let Some(texture_id) = raw.texture_id else {
        return Ok(None);
    };
    if !is_texture_id(&texture_id) {
        return Err(CoreError::Network("unexpected skin service response".into()));
    }
    Ok(Some(ConvertedSkin {
        texture_id,
        model: if raw.is_steve.unwrap_or(true) { SkinModel::Classic } else { SkinModel::Slim },
    }))
}

#[derive(Deserialize)]
struct RawMcApiProfile {
    #[serde(default)]
    xuid: Option<serde_json::Value>,
    #[serde(default, rename = "decodedTexture")]
    decoded_texture: Option<RawDecodedTexture>,
}

#[derive(Deserialize)]
struct RawDecodedTexture {
    #[serde(default)]
    textures: Option<RawTextures>,
}

#[derive(Deserialize)]
struct RawTextures {
    #[serde(default, rename = "SKIN")]
    skin: Option<RawSkinTexture>,
}

#[derive(Deserialize)]
struct RawSkinTexture {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    metadata: Option<RawSkinMetadata>,
}

#[derive(Deserialize)]
struct RawSkinMetadata {
    #[serde(default)]
    model: Option<String>,
}

/// mc-api.io `GET /profile/{xuid}` 응답. 주소는 그대로 쓰지 않고 텍스처 ID만 꺼낸다.
pub fn parse_mc_api_profile(body: &[u8], xuid: &str) -> CoreResult<Option<ConvertedSkin>> {
    let unexpected = || CoreError::Network("unexpected skin service response".into());
    let raw: RawMcApiProfile = serde_json::from_slice(body).map_err(|_| unexpected())?;
    let answered = raw.xuid.map(|value| match value {
        serde_json::Value::String(text) => text,
        other => other.to_string(),
    });
    if answered.is_some_and(|value| value != xuid) {
        return Err(unexpected());
    }
    let Some(skin) = raw.decoded_texture.and_then(|d| d.textures).and_then(|t| t.skin) else {
        return Ok(None);
    };
    let Some(url) = skin.url else {
        return Ok(None);
    };
    let texture_id = TEXTURE_HOST_PATHS
        .iter()
        .find_map(|prefix| url.strip_prefix(prefix))
        .filter(|id| is_texture_id(id))
        .ok_or_else(unexpected)?
        .to_owned();
    let slim = skin.metadata.and_then(|m| m.model).is_some_and(|m| m.eq_ignore_ascii_case("slim"));
    Ok(Some(ConvertedSkin {
        texture_id,
        model: if slim { SkinModel::Slim } else { SkinModel::Classic },
    }))
}

/// 이미지 주소는 고정 도메인에 이 값만 붙여 만든다. 앞자리 0이 빠진 63자 값도 실제로 온다.
pub fn is_texture_id(id: &str) -> bool {
    (MIN_TEXTURE_ID..=MAX_TEXTURE_ID).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc = kind.to_vec();
        crc.extend_from_slice(data);
        out.extend_from_slice(&crc32fast::hash(&crc).to_be_bytes());
        out
    }

    fn header(width: u32, height: u32, depth: u8, color: u8) -> Vec<u8> {
        let mut data = width.to_be_bytes().to_vec();
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&[depth, color, 0, 0, 0]);
        chunk(b"IHDR", &data)
    }

    fn file(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = SIGNATURE.to_vec();
        for part in parts {
            out.extend_from_slice(part);
        }
        out
    }

    /// 형식 검사를 통과하는 작은 스킨 파일
    pub(crate) fn sample_png() -> Vec<u8> {
        file(&[header(64, 64, 8, 6), chunk(b"IDAT", b"pixels"), chunk(b"IEND", b"")])
    }

    #[test]
    fn keeps_image_chunks_and_drops_metadata() {
        let source = file(&[
            header(64, 64, 8, 6),
            chunk(b"tEXt", b"Author\0private name"),
            chunk(b"acTL", b"animation"),
            chunk(b"IDAT", b"pixels"),
            chunk(b"tIME", b"later"),
            chunk(b"IEND", b""),
        ]);
        let mut with_trailer = source.clone();
        with_trailer.extend_from_slice(b"<script>alert(1)</script>");
        let clean = sanitize_png(&with_trailer).unwrap();
        assert_eq!(clean, sample_png());
        assert!(!clean.windows(7).any(|w| w == b"private"));
    }

    #[test]
    fn accepts_legacy_and_palette_skins() {
        assert!(sanitize_png(&file(&[header(64, 32, 8, 6), chunk(b"IDAT", b"x"), chunk(b"IEND", b"")])).is_ok());
        let palette = file(&[
            header(64, 64, 4, 3),
            chunk(b"PLTE", &[0, 0, 0]),
            chunk(b"tRNS", &[0]),
            chunk(b"IDAT", b"x"),
            chunk(b"IEND", b""),
        ]);
        assert_eq!(sanitize_png(&palette).unwrap(), palette);
    }

    #[test]
    fn rejects_bad_files() {
        let good = sample_png();
        let mut flipped = good.clone();
        let idat = flipped.windows(4).position(|w| w == b"IDAT").unwrap();
        flipped[idat + 4] ^= 1;
        let end = chunk(b"IEND", b"");
        let data = chunk(b"IDAT", b"x");
        let cases = [
            b"not a png".to_vec(),
            good[..good.len() - 3].to_vec(),
            flipped,
            vec![0u8; MAX_SKIN_BYTES + 1],
            file(&[header(128, 128, 8, 6), data.clone(), end.clone()]),
            file(&[header(64, 48, 8, 6), data.clone(), end.clone()]),
            file(&[header(64, 64, 16, 6), data.clone(), end.clone()]),
            file(&[header(64, 64, 8, 3), data.clone(), end.clone()]),
            file(&[header(64, 64, 8, 6), end.clone()]),
            file(&[data.clone(), end.clone()]),
            file(&[header(64, 64, 8, 6), chunk(b"ZZZZ", b""), data.clone(), end.clone()]),
            file(&[header(64, 64, 8, 6), header(64, 64, 8, 6), data, end]),
        ];
        for (index, case) in cases.iter().enumerate() {
            assert!(sanitize_png(case).is_err(), "case {index}");
        }
    }

    #[test]
    fn huge_chunk_length_cannot_overflow() {
        let mut bytes = SIGNATURE.to_vec();
        bytes.extend_from_slice(&u32::MAX.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        assert!(sanitize_png(&bytes).is_err());
    }

    #[test]
    fn reads_the_documented_response() {
        assert_eq!(parse_converted_skin(b"{}").unwrap(), None);
        let id = "a".repeat(63);
        let body = format!(r#"{{"hash":"x","is_steve":false,"signature":"s","texture_id":"{id}","value":"v"}}"#);
        assert_eq!(
            parse_converted_skin(body.as_bytes()).unwrap(),
            Some(ConvertedSkin { texture_id: id, model: SkinModel::Slim })
        );
    }

    #[test]
    fn reads_the_measured_mc_api_profile() {
        let id = "b".repeat(64);
        let body = format!(
            r#"{{"name":"x","uuid":"u","xuid":2535400000000001,"cachedAt":1,"textures":{{"value":"v"}},
            "decodedTexture":{{"profileId":"p","signatureRequired":true,
            "textures":{{"SKIN":{{"url":"http://textures.minecraft.net/texture/{id}"}}}}}}}}"#
        );
        assert_eq!(
            parse_mc_api_profile(body.as_bytes(), "2535400000000001").unwrap(),
            Some(ConvertedSkin { texture_id: id.clone(), model: SkinModel::Classic })
        );
        let slim = format!(
            r#"{{"decodedTexture":{{"textures":{{"SKIN":{{"url":"https://textures.minecraft.net/texture/{id}",
            "metadata":{{"model":"slim"}}}}}}}}}}"#
        );
        assert_eq!(parse_mc_api_profile(slim.as_bytes(), "1").unwrap().unwrap().model, SkinModel::Slim);
        assert_eq!(parse_mc_api_profile(br#"{"name":"x"}"#, "1").unwrap(), None);
        assert_eq!(parse_mc_api_profile(br#"{"decodedTexture":{"textures":{}}}"#, "1").unwrap(), None);
    }

    #[test]
    fn mc_api_answer_cannot_redirect_or_mix_players() {
        let id = "c".repeat(64);
        for url in [
            format!("https://evil.example/texture/{id}"),
            format!("https://textures.minecraft.net.evil.example/texture/{id}"),
            format!("https://textures.minecraft.net/texture/{id}/../x"),
            format!("https://textures.minecraft.net/other/{id}"),
            "https://textures.minecraft.net/texture/short".to_owned(),
        ] {
            let body = serde_json::json!({ "decodedTexture": { "textures": { "SKIN": { "url": url } } } }).to_string();
            assert!(parse_mc_api_profile(body.as_bytes(), "1").is_err(), "{url}");
        }
        let other = format!(
            r#"{{"xuid":222,"decodedTexture":{{"textures":{{"SKIN":{{"url":"https://textures.minecraft.net/texture/{id}"}}}}}}}}"#
        );
        assert!(parse_mc_api_profile(other.as_bytes(), "111").is_err());
        assert!(parse_mc_api_profile(b"<html>", "1").is_err());
    }

    #[test]
    fn texture_ids_cannot_change_the_url() {
        for bad in ["", "abc", "../../evil", &"g".repeat(64), &"A".repeat(64), &format!("{}/x", "a".repeat(40)), &"a".repeat(65)] {
            assert!(!is_texture_id(bad), "{bad}");
            let body = serde_json::json!({ "texture_id": bad }).to_string();
            assert!(parse_converted_skin(body.as_bytes()).is_err(), "{bad}");
        }
        assert!(parse_converted_skin(b"not json").is_err());
    }
}
