//! Cliente mínimo para endpoints Torznab/Newznab.
//!
//! Solo hace `t=search` y parsea los `<item>` del RSS. No usa un índice
//! propio: la fuente es la que decide qué devuelve.

use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};

use super::{Category, SearchError, SearchResult, SearchSource};

pub async fn search(
    client: &reqwest::Client,
    source: &SearchSource,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchResult>, SearchError> {
    let mut url = reqwest::Url::parse(&source.url).map_err(|_| SearchError::InvalidUrl)?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("t", "search");
        pairs.append_pair("q", query);
        pairs.append_pair("limit", &limit.to_string());
    }

    let response = client
        .get(url)
        .send()
        .await
        .map_err(|err| SearchError::Network(err.to_string()))?;
    if !response.status().is_success() {
        return Err(SearchError::Http(response.status().as_u16()));
    }
    let body = response
        .bytes()
        .await
        .map_err(|err| SearchError::Network(err.to_string()))?;
    parse(&body, &source.name)
}

#[derive(Default)]
struct Item {
    title: Option<String>,
    link: Option<String>,
    pub_date: Option<String>,
    enclosure_url: Option<String>,
    enclosure_length: Option<u64>,
    category_text: Option<String>,
    category_id: Option<u32>,
    seeders: Option<u32>,
    leechers: Option<u32>,
    size: Option<u64>,
    infohash: Option<String>,
    magnet: Option<String>,
    password: Option<bool>,
}

impl Item {
    fn finish(self, source_name: &str) -> Option<SearchResult> {
        let title = self.title?;
        if title.trim().is_empty() {
            return None;
        }

        let category = self
            .category_id
            .map(Category::from_torznab)
            .or_else(|| {
                self.category_text
                    .as_deref()
                    .map(Category::from_category_text)
            })
            .unwrap_or_else(|| Category::from_title(&title));
        let category_hint = self
            .category_text
            .clone()
            .or_else(|| self.category_id.map(|id| id.to_string()));

        let mut magnet = self.magnet;
        let mut torrent_url = None;
        let mut details_url = None;
        if let Some(link) = self.link {
            if link.starts_with("magnet:?") {
                magnet = Some(link);
            } else if link.to_ascii_lowercase().contains(".torrent") {
                torrent_url = Some(link);
            } else {
                details_url = Some(link);
            }
        }
        if torrent_url.is_none() {
            if let Some(url) = self.enclosure_url {
                if url.starts_with("http://") || url.starts_with("https://") {
                    torrent_url = Some(url);
                }
            }
        }
        if magnet.is_none() {
            if let Some(hash) = &self.infohash {
                magnet = Some(format!("magnet:?xt=urn:btih:{hash}"));
            }
        }
        let infohash = self
            .infohash
            .or_else(|| magnet.as_deref().and_then(super::magnet_infohash));

        Some(SearchResult {
            title,
            source: source_name.to_owned(),
            size_bytes: self.size.or(self.enclosure_length),
            published: self.pub_date,
            seeders: self.seeders,
            leechers: self.leechers,
            category,
            category_hint,
            magnet,
            torrent_url,
            details_url,
            infohash,
            password: self.password,
        })
    }
}

pub fn parse(xml: &[u8], source_name: &str) -> Result<Vec<SearchResult>, SearchError> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text(true);

    let mut buf = Vec::new();
    let mut items = Vec::new();
    let mut in_item = false;
    let mut item = Item::default();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(event)) => {
                let name = event.local_name();
                match name.as_ref() {
                    b"item" => {
                        in_item = true;
                        item = Item::default();
                    }
                    b"title" if in_item => {
                        item.title = Some(read_text(&mut reader, &event)?);
                    }
                    b"link" if in_item => {
                        item.link = Some(read_text(&mut reader, &event)?);
                    }
                    b"pubDate" if in_item => {
                        item.pub_date = Some(read_text(&mut reader, &event)?);
                    }
                    b"category" if in_item => {
                        item.category_text = Some(read_text(&mut reader, &event)?);
                    }
                    b"enclosure" if in_item => read_enclosure(&event, &mut item),
                    b"attr" if in_item => read_attr(&event, &mut item),
                    _ => {}
                }
            }
            Ok(Event::Empty(event)) if in_item => match event.local_name().as_ref() {
                b"enclosure" => read_enclosure(&event, &mut item),
                b"attr" => read_attr(&event, &mut item),
                _ => {}
            },
            Ok(Event::End(event)) if event.local_name().as_ref() == b"item" => {
                in_item = false;
                if let Some(result) = std::mem::take(&mut item).finish(source_name) {
                    items.push(result);
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(SearchError::Parse(err.to_string())),
            _ => {}
        }
        buf.clear();
    }

    Ok(items)
}

fn read_text(reader: &mut Reader<&[u8]>, event: &BytesStart<'_>) -> Result<String, SearchError> {
    let text = reader
        .read_text(event.name())
        .map_err(|err| SearchError::Parse(err.to_string()))?;
    text.xml10_content()
        .map(|text| text.into_owned())
        .map_err(|err| SearchError::Parse(err.to_string()))
}

fn read_enclosure(event: &BytesStart<'_>, item: &mut Item) {
    for attr in event.attributes().flatten() {
        let value = String::from_utf8_lossy(&attr.value).into_owned();
        match attr.key.local_name().as_ref() {
            b"url" => item.enclosure_url = Some(value),
            b"length" => item.enclosure_length = value.parse().ok(),
            _ => {}
        }
    }
}

fn read_attr(event: &BytesStart<'_>, item: &mut Item) {
    let mut name = None;
    let mut value = None;
    for attr in event.attributes().flatten() {
        let text = String::from_utf8_lossy(&attr.value).into_owned();
        match attr.key.local_name().as_ref() {
            b"name" => name = Some(text),
            b"value" => value = Some(text),
            _ => {}
        }
    }
    let (Some(name), Some(value)) = (name, value) else {
        return;
    };
    match name.to_ascii_lowercase().as_str() {
        "seeders" => item.seeders = value.parse().ok(),
        "peers" | "leechers" => item.leechers = value.parse().ok(),
        "category" => {
            if let Ok(id) = value.parse() {
                item.category_id = Some(id);
            } else {
                item.category_text = Some(value);
            }
        }
        "size" => item.size = value.parse().ok(),
        "infohash" => item.infohash = Some(value),
        "magneturl" => item.magnet = Some(value),
        "password" => {
            item.password = Some(matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            ))
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed">
  <channel>
    <item>
      <title>Pelicula.2024.1080p.mkv</title>
      <guid>https://tracker.test/details/1</guid>
      <link>https://tracker.test/download/1.torrent</link>
      <pubDate>Mon, 08 Dec 2026 12:00:00 +0000</pubDate>
      <enclosure url="https://tracker.test/download/1.torrent" length="123456" type="application/x-bittorrent" />
      <torznab:attr name="seeders" value="42" />
      <torznab:attr name="peers" value="7" />
      <torznab:attr name="category" value="2000" />
      <torznab:attr name="infohash" value="0123456789abcdef0123456789abcdef01234567" />
    </item>
    <item>
      <title>Disco.flac</title>
      <link>magnet:?xt=urn:btih:abcdefabcdefabcdefabcdefabcdefabcdefabcd</link>
      <torznab:attr name="seeders" value="3" />
      <torznab:attr name="category" value="3000" />
    </item>
  </channel>
</rss>"#;

    #[test]
    fn parses_torznab_items() {
        let items = parse(SAMPLE.as_bytes(), "Prueba").expect("XML válido");
        assert_eq!(items.len(), 2);

        let movie = &items[0];
        assert_eq!(movie.title, "Pelicula.2024.1080p.mkv");
        assert_eq!(movie.source, "Prueba");
        assert_eq!(movie.size_bytes, Some(123_456));
        assert_eq!(movie.seeders, Some(42));
        assert_eq!(movie.leechers, Some(7));
        assert_eq!(movie.category, Category::Videos);
        assert_eq!(
            movie.torrent_url.as_deref(),
            Some("https://tracker.test/download/1.torrent")
        );
        assert_eq!(
            movie.infohash.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );

        let music = &items[1];
        assert_eq!(music.category, Category::Music);
        assert!(music.magnet.as_deref().unwrap().starts_with("magnet:?"));
        assert_eq!(
            music.infohash.as_deref(),
            Some("abcdefabcdefabcdefabcdefabcdefabcdefabcd")
        );
    }
}
