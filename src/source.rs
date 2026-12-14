use crate::soundcloud::{clean_and_normalize_url, is_playlist_url, is_soundcloud_url};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    SoundCloud,
    YouTube,
    YouTubeMusic,
}

impl Platform {
    pub fn label(self) -> &'static str {
        match self {
            Self::SoundCloud => "SoundCloud",
            Self::YouTube => "YouTube",
            Self::YouTubeMusic => "YouTube Music",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedUrl {
    SoundCloudTrack(String),
    SoundCloudPlaylist(String),
    YouTubeVideo {
        platform: Platform,
        video_id: String,
        canonical_url: String,
    },
    YouTubePlaylist {
        platform: Platform,
        list_id: String,
        browse_id: Option<String>,
        canonical_url: String,
    },
    YouTubeVideoInPlaylist {
        platform: Platform,
        video_id: String,
        list_id: String,
        video_url: String,
        playlist_url: String,
    },
}

impl ParsedUrl {
    pub fn platform(&self) -> Platform {
        match self {
            Self::SoundCloudTrack(_) | Self::SoundCloudPlaylist(_) => Platform::SoundCloud,
            Self::YouTubeVideo { platform, .. }
            | Self::YouTubePlaylist { platform, .. }
            | Self::YouTubeVideoInPlaylist { platform, .. } => *platform,
        }
    }

    pub fn supports_single(&self) -> bool {
        matches!(
            self,
            Self::SoundCloudTrack(_)
                | Self::YouTubeVideo { .. }
                | Self::YouTubeVideoInPlaylist { .. }
        )
    }

    pub fn supports_playlist(&self) -> bool {
        matches!(
            self,
            Self::SoundCloudPlaylist(_)
                | Self::YouTubePlaylist { .. }
                | Self::YouTubeVideoInPlaylist { .. }
        )
    }

    pub fn is_playlist_primary(&self) -> bool {
        matches!(
            self,
            Self::SoundCloudPlaylist(_) | Self::YouTubePlaylist { .. }
        )
    }

    pub fn kind_badge(&self) -> &'static str {
        match self {
            Self::SoundCloudTrack(_) => "SoundCloud · Track",
            Self::SoundCloudPlaylist(_) => "SoundCloud · Playlist",
            Self::YouTubeVideo {
                platform: Platform::YouTubeMusic,
                ..
            } => "YouTube Music · Track",
            Self::YouTubeVideo { .. } => "YouTube · Video",
            Self::YouTubePlaylist {
                platform: Platform::YouTubeMusic,
                browse_id: Some(_),
                ..
            } => "YouTube Music · Album / Playlist",
            Self::YouTubePlaylist {
                platform: Platform::YouTubeMusic,
                ..
            } => "YouTube Music · Playlist",
            Self::YouTubePlaylist { .. } => "YouTube · Playlist",
            Self::YouTubeVideoInPlaylist {
                platform: Platform::YouTubeMusic,
                ..
            } => "YouTube Music · Track + Playlist",
            Self::YouTubeVideoInPlaylist { .. } => "YouTube · Video + Playlist",
        }
    }
}

pub fn parse_url(raw: &str) -> Option<ParsedUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if is_soundcloud_url(trimmed) {
        let cleaned = clean_and_normalize_url(trimmed);
        if is_playlist_url(&cleaned) {
            return Some(ParsedUrl::SoundCloudPlaylist(cleaned));
        }
        return Some(ParsedUrl::SoundCloudTrack(cleaned));
    }

    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }

    let host = parsed.host_str()?.to_ascii_lowercase();
    let platform = match host.as_str() {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "youtu.be" => Platform::YouTube,
        "music.youtube.com" => Platform::YouTubeMusic,
        _ => return None,
    };

    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();

    let mut video_id: Option<String> = None;
    let mut list_id: Option<String> = None;
    let mut browse_id: Option<String> = None;

    for (k, v) in parsed.query_pairs() {
        if k == "v" && is_valid_yt_video_id(&v) {
            video_id = Some(v.into_owned());
        } else if k == "list" && is_valid_yt_list_id(&v) {
            list_id = Some(v.into_owned());
        }
    }

    if host == "youtu.be" {
        if let Some(seg) = segments.first() {
            if is_valid_yt_video_id(seg) {
                video_id = Some((*seg).to_string());
            }
        }
    } else if segments.len() >= 2 {
        match segments[0] {
            "shorts" | "embed" | "live" | "v" => {
                if is_valid_yt_video_id(segments[1]) {
                    video_id = Some(segments[1].to_string());
                }
            }
            "browse" => {
                let bid = segments[1].trim();
                if is_valid_yt_list_id(bid) {
                    browse_id = Some(bid.to_string());
                    let stripped = bid.strip_prefix("VL").unwrap_or(bid);
                    list_id = Some(stripped.to_string());
                }
            }
            _ => {}
        }
    }

    let host_prefix = match platform {
        Platform::YouTubeMusic => "https://music.youtube.com",
        _ => "https://www.youtube.com",
    };

    match (video_id, list_id, browse_id) {
        (Some(vid), Some(lid), None) => Some(ParsedUrl::YouTubeVideoInPlaylist {
            platform,
            video_id: vid.clone(),
            list_id: lid.clone(),
            video_url: format!("{host_prefix}/watch?v={vid}"),
            playlist_url: format!("{host_prefix}/playlist?list={lid}"),
        }),
        (_, Some(lid), bid) => {
            let canonical_url = if let Some(ref b) = bid {
                format!("{host_prefix}/browse/{b}")
            } else {
                format!("{host_prefix}/playlist?list={lid}")
            };
            Some(ParsedUrl::YouTubePlaylist {
                platform,
                list_id: lid,
                browse_id: bid,
                canonical_url,
            })
        }
        (Some(vid), None, None) => Some(ParsedUrl::YouTubeVideo {
            platform,
            canonical_url: format!("{host_prefix}/watch?v={vid}"),
            video_id: vid,
        }),
        _ => None,
    }
}

fn is_valid_yt_video_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_valid_yt_list_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_soundcloud_urls() {
        let t = parse_url("https://m.soundcloud.com/artist/track/?utm_source=x").unwrap();
        assert_eq!(t.platform(), Platform::SoundCloud);
        assert!(t.supports_single());
        assert!(!t.supports_playlist());
        assert_eq!(t.kind_badge(), "SoundCloud · Track");

        let p = parse_url("https://soundcloud.com/artist/sets/mix").unwrap();
        assert_eq!(p.platform(), Platform::SoundCloud);
        assert!(!p.supports_single());
        assert!(p.supports_playlist());
        assert!(p.is_playlist_primary());
        assert_eq!(p.kind_badge(), "SoundCloud · Playlist");
    }

    #[test]
    fn classifies_youtube_and_youtube_music_urls() {
        let v1 = parse_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=10s").unwrap();
        assert_eq!(
            v1,
            ParsedUrl::YouTubeVideo {
                platform: Platform::YouTube,
                video_id: "dQw4w9WgXcQ".into(),
                canonical_url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            }
        );

        let v2 = parse_url("https://youtu.be/dQw4w9WgXcQ?si=abc").unwrap();
        assert_eq!(
            v2,
            ParsedUrl::YouTubeVideo {
                platform: Platform::YouTube,
                video_id: "dQw4w9WgXcQ".into(),
                canonical_url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            }
        );

        let v3 = parse_url("https://www.youtube.com/shorts/abc123XYZ_-").unwrap();
        assert!(matches!(
            v3,
            ParsedUrl::YouTubeVideo {
                platform: Platform::YouTube,
                ..
            }
        ));

        let v4 = parse_url("https://www.youtube.com/live/abc123XYZ_-").unwrap();
        assert!(matches!(v4, ParsedUrl::YouTubeVideo { .. }));

        let v5 = parse_url("https://www.youtube.com/embed/abc123XYZ_-").unwrap();
        assert!(matches!(v5, ParsedUrl::YouTubeVideo { .. }));

        let pl = parse_url("https://www.youtube.com/playlist?list=PLeFGGPbf3tlhdG2msNhAa60ifird5L4N1")
            .unwrap();
        assert!(!pl.supports_single());
        assert!(pl.supports_playlist());
        assert!(pl.is_playlist_primary());
        assert_eq!(pl.kind_badge(), "YouTube · Playlist");

        let combo = parse_url("https://music.youtube.com/watch?v=FGBhQbmPwH8&list=OLAK5uy_abc123")
            .unwrap();
        assert_eq!(combo.platform(), Platform::YouTubeMusic);
        assert!(combo.supports_single());
        assert!(combo.supports_playlist());
        assert!(!combo.is_playlist_primary());
        assert_eq!(combo.kind_badge(), "YouTube Music · Track + Playlist");

        let ytm_alb = parse_url("https://music.youtube.com/browse/MPREb_1234567890").unwrap();
        assert_eq!(ytm_alb.platform(), Platform::YouTubeMusic);
        assert!(ytm_alb.supports_playlist());
        assert_eq!(ytm_alb.kind_badge(), "YouTube Music · Album / Playlist");

        assert!(parse_url("https://example.com/watch?v=dQw4w9WgXcQ").is_none());
        assert!(parse_url("not a url").is_none());
    }
}
