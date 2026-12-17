use super::*;
use rusqlite::{Connection, OpenFlags};

pub async fn search(app: &App, owner: u32, args: &Value) -> Result<Value> {
    ensure!(
        app.settings.borrow().agent_search && !headless(),
        "History and bookmark search is off. The user can allow it in Agent Control."
    );
    let path = app.data_dir.join("browser.db");
    let history = args["source"] == "history";
    let query = args["query"].as_str().unwrap().trim().to_owned();
    ensure!(
        !query.is_empty() && query.len() <= 256,
        "Supply a nonempty search of at most 256 bytes."
    );
    let matches = gio::spawn_blocking(move || {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        find(&db, history, &query)
    })
    .await
    .unwrap()?;
    ensure!(
        connected(app, owner) && app.settings.borrow().agent_search,
        "Access revoked."
    );
    Ok(untrusted(json!(matches)))
}

fn find(db: &Connection, history: bool, query: &str) -> Result<Vec<Value>> {
    let source = if history { "history" } else { "bookmarks" };
    let order = if history { "last DESC" } else { "title COLLATE NOCASE" };
    let mut stmt = db.prepare(&format!(
        "SELECT url,title FROM {source}
        WHERE instr(lower(title),lower(?1)) OR instr(lower(url),lower(?1)) ORDER BY {order} LIMIT 30"
    ))?;
    let mut rows = stmt.query([query])?;
    let mut matches = Vec::new();
    while let Some(row) = rows.next()? {
        let url: String = row.get(0)?;
        let title: String = row.get(1)?;
        if web(&url) && url.len() <= 4096 {
            matches.push(json!({"url":url,"title":title.chars().take(250).collect::<String>()}));
        }
    }
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_is_separate_and_filters_non_web_addresses() {
        assert!(!crate::settings::Settings::default().agent_search);
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE bookmarks(url,title);
            INSERT INTO bookmarks VALUES ('https://example.org/','Read 50%'), ('file:///secret','Read 50%');
            CREATE TABLE history(url,title,last);
            INSERT INTO history VALUES ('https://other.org/','Read more',1);",
        )
        .unwrap();
        assert_eq!(find(&db, false, "50%").unwrap().len(), 1);
        assert_eq!(find(&db, true, "READ").unwrap()[0]["url"], "https://other.org/");
        assert!(find(&db, true, "%").unwrap().is_empty());
    }
}
