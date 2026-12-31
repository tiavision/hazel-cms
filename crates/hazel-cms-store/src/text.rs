//! Text compared without regard to case, and in the order of a dictionary. SQLite's `lower()` knows only the letters of
//! ASCII, and a host's pool may not have functions of ours, so the rest is said in SQL.

/// `column` for a comparison with `needle` without regard to case, and what to compare it with.
pub(crate) fn any_case(column: &str, needle: &str) -> (String, String) {
    let needle = needle.to_lowercase();
    let mut sql = format!("lower({column})");
    let mut seen = std::collections::BTreeSet::new();
    // Only the letters that are looked for matter. (A bound, since each one makes the statement deeper.)
    for c in needle.chars().filter(|c| !c.is_ascii()).take(200) {
        let mut upper = c.to_uppercase();
        if let (Some(u), None) = (upper.next(), upper.next())
            && u != c
            && seen.insert(c)
        {
            sql = format!("replace({sql}, '{u}', '{c}')");
        }
    }
    (sql, needle)
}

/// Letters that sort like others: as German dictionaries have it, `ä` like `a`.
const SORTED_AS: &[(&str, &str)] = &[
    ("äÄàÀáÁâÂãÃåÅ", "a"),
    ("æÆ", "ae"),
    ("çÇčČ", "c"),
    ("éÉèÈêÊëË", "e"),
    ("íÍìÌîÎïÏ", "i"),
    ("ñÑ", "n"),
    ("öÖóÓòÒôÔõÕøØ", "o"),
    ("œŒ", "oe"),
    ("šŠ", "s"),
    ("ß", "ss"),
    ("üÜúÚùÙûÛ", "u"),
    ("žŽ", "z"),
];

/// What `column` is sorted by. Says the same as [`sort_text`].
pub(crate) fn sort_sql(column: &str) -> String {
    let mut sql = format!("lower({column})");
    for (letters, like) in SORTED_AS {
        for c in letters.chars() {
            sql = format!("replace({sql}, '{c}', '{like}')");
        }
    }
    sql
}

/// What `text` is sorted by.
pub(crate) fn sort_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match SORTED_AS.iter().find(|(letters, _)| letters.contains(c)) {
            Some((_, like)) => out.push_str(like),
            None => out.push(c.to_ascii_lowercase()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sql_and_rust_agree() {
        let store = crate::SqliteStore::memory().await.unwrap();
        for text in ["Äpfel", "STRAßE", "Émile Zola", "Œuvre Čapek", "日本 İ", "it's"] {
            let sql = format!("SELECT {}", sort_sql("?"));
            let got: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(text)
                .fetch_one(store.pool())
                .await
                .unwrap();
            assert_eq!(got, sort_text(text));
        }
        for (text, needle, found) in [
            ("Übersicht.png", "übersicht", true),
            ("übersicht.png", "ÜBER", true),
            ("ΑΘΉΝΑ", "αθήνα", true),
            ("Ubersicht", "über", false),
        ] {
            let (column, needle) = any_case("?", needle);
            let sql = format!("SELECT instr({column}, ?) > 0");
            let got: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(text)
                .bind(needle)
                .fetch_one(store.pool())
                .await
                .unwrap();
            assert_eq!(got, found, "{text}");
        }
    }
}
