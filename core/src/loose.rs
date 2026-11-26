//! BUG-404: 띄어쓰기를 무시하고 찾기.
//!
//! 한국어는 띄어쓰기가 사람마다 다르다 — "알림함" 과 "알림 함" 은 같은 말이다. 그래서 글 찾기는 **검색어와 글
//! 양쪽에서 띄어쓰기(공백 · 탭 · 줄바꿈 등)를 빼고** 맞춘다. 대소문자도 무시한다. 찾은 자리는 원문 위치로
//! 되돌린다(발췌 · 칠하기). 화면(`gui/frontend/src/lib/utils/loose-match.ts`)과 같은 규칙이다.

/// 띄어쓰기를 빼고 소문자로.
pub fn squeeze(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// `hay` 에 `needle` 이 띄어쓰기를 무시하고 들어 있나. 띄어쓰기뿐인 검색어는 아무것도 찾지 않는다.
pub fn contains(hay: &str, needle: &str) -> bool {
    let n = squeeze(needle);
    !n.is_empty() && squeeze(hay).contains(&n)
}

/// 처음 맞은 곳 — 원문의 **글자(char) 위치**. 없으면 `None`.
pub fn find_char(hay: &str, needle: &str) -> Option<usize> {
    let n = squeeze(needle);
    if n.is_empty() {
        return None;
    }
    // 소문자화가 한 글자를 여러 글자로 펼칠 수 있어(BUG-249) 줄인 글의 글자마다 원문 위치를 함께 적는다.
    let mut squeezed = String::with_capacity(hay.len());
    let mut origin: Vec<usize> = Vec::with_capacity(hay.len());
    for (i, ch) in hay.chars().enumerate() {
        if ch.is_whitespace() {
            continue;
        }
        for lc in ch.to_lowercase() {
            squeezed.push(lc);
            origin.push(i);
        }
    }
    let byte = squeezed.find(&n)?;
    origin.get(squeezed[..byte].chars().count()).copied()
}

/// SQL 에서 같은 일 — 칸에서 띄어쓰기를 지운다. 비교할 값도 [`strip_gaps`] 로 띄어쓰기를 빼서 묶는다.
/// SQLite 의 `LOWER` 는 ASCII 만 바꾸므로 소문자화는 양쪽 모두 `LOWER` 에 맡긴다.
pub fn sql(col: &str) -> String {
    // 공백 · 탭 · 줄바꿈 · CR · 줄바꿈 없는 공백(NBSP) · 전각 공백.
    let mut e = col.to_string();
    for code in [32, 9, 10, 13, 160, 12288] {
        e = format!("REPLACE({e}, char({code}), '')");
    }
    e
}

/// 띄어쓰기만 뺀다(대소문자는 그대로 — SQL 쪽 `LOWER` 가 맡는다).
pub fn strip_gaps(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_on_either_side_do_not_matter() {
        assert!(contains("알림 함을 연다", "알림함"));
        assert!(contains("알림함을 연다", "알림 함"));
        assert!(contains("알림\n함", "알림함"));
        assert!(contains("Dark Theme", "darktheme"));
        assert!(!contains("알림 카드", "알림함"));
        assert!(!contains("무엇이든", "  "));
    }

    #[test]
    fn find_char_points_into_the_original() {
        assert_eq!(find_char("새 알림 함", "알림함"), Some(2));
        assert_eq!(find_char("İx 알림", "알림"), Some(3));
        assert_eq!(find_char("abc", "z"), None);
    }

    #[tokio::test]
    async fn sql_expr_matches_like_contains() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        let q = format!("SELECT {} LIKE '%' || LOWER(?2) || '%'", sql("LOWER(?1)"));
        for (hay, needle, want) in [
            ("알림 함을\n연다", "알림함", true),
            ("Dark\u{3000}Theme", "DARKTHEME", true),
            ("알림 카드", "알림함", false),
        ] {
            let (got,): (bool,) = sqlx::query_as(&q)
                .bind(hay)
                .bind(strip_gaps(needle))
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(got, want, "{hay} / {needle}");
        }
    }
}
