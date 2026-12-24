use crate::{profile, windows};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

pub struct Store(pub Connection, bool);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Stopped,
    Core,
    SystemProxy,
    Tun,
}

impl Store {
    pub fn temporary(&self) -> bool {
        self.1
    }
    fn bytes(&self, src: &[u8], encrypt: bool) -> Result<Vec<u8>> {
        if self.temporary() {
            Ok(src.to_vec())
        } else {
            windows::protect(src, encrypt)
        }
    }
    fn temporary_db() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA temp_store=MEMORY;")?;
        Self::initialize(db, true)
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let probe = b"rill vault";
        if windows::protect(probe, true)
            .and_then(|v| windows::protect(&v, false))
            .as_deref()
            .ok()
            != Some(probe.as_slice())
        {
            return Self::temporary_db();
        }
        Self::initialize(Connection::open(path)?, false)
    }
    fn initialize(db: Connection, temporary: bool) -> Result<Self> {
        let store = Self(db, temporary);
        let db = &store.0;
        db.execute_batch(
            "
          PRAGMA foreign_keys=ON;
          PRAGMA secure_delete=ON;
          CREATE TABLE IF NOT EXISTS profiles(
             id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, payload BLOB NOT NULL,
             url BLOB, count INTEGER NOT NULL, updated INTEGER NOT NULL DEFAULT (unixepoch())
          );
          CREATE TABLE IF NOT EXISTS settings(
             id INTEGER PRIMARY KEY CHECK(id=1),port INTEGER NOT NULL,mode TEXT NOT NULL,
             active INTEGER NOT NULL REFERENCES profiles(id)
          );
          CREATE TABLE IF NOT EXISTS preferences(
             id INTEGER PRIMARY KEY CHECK(id=1),close_action TEXT NOT NULL
          );
          CREATE TABLE IF NOT EXISTS last_session(
             id INTEGER PRIMARY KEY CHECK(id=1),
             core_running INTEGER NOT NULL CHECK(core_running IN (0,1)),
             system_proxy INTEGER NOT NULL CHECK(system_proxy IN (0,1) AND system_proxy<=core_running)
          );
          INSERT OR IGNORE INTO last_session(id,core_running,system_proxy) VALUES(1,0,0);
          CREATE TABLE IF NOT EXISTS update_resume(
             id INTEGER PRIMARY KEY CHECK(id=1), version TEXT NOT NULL, created INTEGER NOT NULL
          );
          CREATE TABLE IF NOT EXISTS choices(
             profile INTEGER NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
             group_name TEXT NOT NULL, node TEXT NOT NULL, PRIMARY KEY(profile,group_name)
          );",
        )?;
        // Earlier versions saved only the core and system proxy switches.
        let has_tun: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('last_session') WHERE name='tun')",
            [],
            |r| r.get(0),
        )?;
        if !has_tun {
            db.execute_batch(
                "ALTER TABLE last_session ADD COLUMN tun INTEGER NOT NULL DEFAULT 0
                 CHECK(tun IN (0,1) AND tun+system_proxy<=core_running);",
            )?;
        }
        if db.query_row("SELECT count(*) FROM profiles", [], |r| r.get::<_, i64>(0))? == 0 {
            let initial = profile::normalize(profile::BASE)?;
            db.execute(
                "INSERT INTO profiles(id,name,payload,count) VALUES(1,'本地直连',?1,0)",
                [store.bytes(&serde_json::to_vec(&initial)?, true)?],
            )?;
        }
        db.execute("INSERT OR IGNORE INTO settings VALUES(1,7890,'rule',1)", [])?;
        db.execute("INSERT OR IGNORE INTO preferences VALUES(1,'tray')", [])?;
        Ok(store)
    }
    pub fn last_session(&self) -> Result<SessionState> {
        Ok(self.0.query_row(
            "SELECT core_running,system_proxy,tun FROM last_session WHERE id=1",
            [],
            |r| {
                Ok(match (r.get(0)?, r.get(1)?, r.get(2)?) {
                    (true, false, true) => SessionState::Tun,
                    (true, true, false) => SessionState::SystemProxy,
                    (true, false, false) => SessionState::Core,
                    _ => SessionState::Stopped,
                })
            },
        )?)
    }
    pub fn set_last_session(&self, state: SessionState) -> Result<()> {
        self.0.execute(
            "UPDATE last_session SET core_running=?1,system_proxy=?2,tun=?3 WHERE id=1",
            params![
                state != SessionState::Stopped,
                state == SessionState::SystemProxy,
                state == SessionState::Tun
            ],
        )?;
        Ok(())
    }
    pub fn mark_update(&self, version: &str) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO update_resume VALUES(1,?1,unixepoch())",
            [version],
        )?;
        Ok(())
    }
    // Consume even a mismatched or expired marker, e.g. after a canceled installer.
    pub fn take_update(&self, version: &str) -> Result<bool> {
        Ok(self
            .0
            .query_row(
                "DELETE FROM update_resume WHERE id=1
             RETURNING version=?1 AND unixepoch()-created BETWEEN 0 AND 1800",
                [version],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }
    pub fn close_action(&self) -> Result<String> {
        Ok(self
            .0
            .query_row("SELECT close_action FROM preferences WHERE id=1", [], |r| {
                r.get(0)
            })?)
    }
    pub fn set_close_action(&self, value: &str) -> Result<()> {
        ensure!(matches!(value, "tray" | "exit"), "关闭行为无效");
        self.0
            .execute("UPDATE preferences SET close_action=?1 WHERE id=1", [value])?;
        Ok(())
    }
    pub fn settings(&self) -> Result<(u16, String, i64)> {
        Ok(self.0.query_row(
            "SELECT port,mode,active FROM settings WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?)
    }
    pub fn list(&self) -> Result<Vec<Value>> {
        let mut q = self.0.prepare(
            "SELECT id,name,count,updated,url IS NOT NULL FROM profiles ORDER BY id DESC",
        )?;
        let items=q.query_map([],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"count":r.get::<_,i64>(2)?,"updated":r.get::<_,i64>(3)?,"subscription":r.get::<_,bool>(4)?})))?;
        Ok(items.collect::<Result<Vec<_>, _>>()?)
    }
    pub fn config(&self, id: i64) -> Result<Value> {
        let bytes = self
            .0
            .query_row("SELECT payload FROM profiles WHERE id=?1", [id], |r| {
                r.get::<_, Vec<u8>>(0)
            })?;
        Ok(serde_json::from_slice(&self.bytes(&bytes, false)?)?)
    }
    pub fn address(&self, id: i64) -> Result<String> {
        let url = self
            .0
            .query_row("SELECT url FROM profiles WHERE id=?1", [id], |r| {
                r.get::<_, Option<Vec<u8>>>(0)
            })?
            .context("该配置没有订阅地址")?;
        Ok(String::from_utf8(self.bytes(&url, false)?)?)
    }
    fn check_name(&self, name: &str, except: i64) -> Result<()> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 60 && !name.chars().any(char::is_control),
            "配置名称需要 1 到 60 个字符"
        );
        ensure!(
            !self.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM profiles WHERE name=?1 AND id<>?2)",
                params![name, except],
                |r| r.get::<_, bool>(0)
            )?,
            "已有同名配置，请更换名称"
        );
        Ok(())
    }
    pub fn check_edit(&self, id: i64, name: &str, replace: bool) -> Result<()> {
        ensure!(id > 1, "内置配置不可编辑");
        self.check_name(name, id)?;
        let subscription: bool = self
            .0
            .query_row(
                "SELECT url IS NOT NULL FROM profiles WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .context("配置不存在")?;
        ensure!(!replace || subscription, "本地配置不能更换订阅地址");
        Ok(())
    }
    pub fn rename(&self, id: i64, name: &str) -> Result<()> {
        self.check_edit(id, name, false)?;
        // Renames do not read/replace credentials or change the last content update time.
        ensure!(
            self.0.execute(
                "UPDATE profiles SET name=?1 WHERE id=?2",
                params![name.trim(), id]
            )? == 1,
            "配置不存在"
        );
        Ok(())
    }
    pub fn replace_subscription(&self, id: i64, name: &str, url: &str, v: &Value) -> Result<()> {
        self.check_edit(id, name, true)?;
        ensure!(!url.trim().is_empty(), "请输入新的订阅地址");
        let data = self.bytes(&serde_json::to_vec(v)?, true)?;
        let link = self.bytes(url.trim().as_bytes(), true)?;
        // One statement commits all fields together, retaining the id and saved choices.
        ensure!(self.0.execute("UPDATE profiles SET name=?1,payload=?2,url=?3,count=?4,updated=unixepoch() WHERE id=?5 AND url IS NOT NULL",
            params![name.trim(),data,link,profile::node_count(v),id]).context("无法写入订阅，原配置已保留")?==1,"订阅不存在");
        Ok(())
    }
    pub fn add(&self, name: &str, v: &Value, url: Option<&str>) -> Result<()> {
        let name = name.trim();
        self.check_name(name, 0)?;
        let data = self.bytes(&serde_json::to_vec(v)?, true)?;
        let link = url.map(|x| self.bytes(x.as_bytes(), true)).transpose()?;
        let count = profile::node_count(v);
        self.0
            .execute(
                "INSERT INTO profiles(name,payload,url,count) VALUES(?1,?2,?3,?4)",
                params![name, data, link, count],
            )
            .context("无法保存配置，请检查磁盘空间和数据目录权限")?;
        Ok(())
    }
    pub fn update(&self, id: i64, v: &Value) -> Result<()> {
        let data = self.bytes(&serde_json::to_vec(v)?, true)?;
        let count = profile::node_count(v);
        ensure!(
            id > 1
                && self.0.execute(
                    "UPDATE profiles SET payload=?1,count=?2,updated=unixepoch() WHERE id=?3",
                    params![data, count, id]
                )? == 1,
            "配置不存在"
        );
        Ok(())
    }
    pub fn choose(&self, id: i64, group: &str, node: &str) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO choices VALUES(?1,?2,?3)",
            params![id, group, node],
        )?;
        Ok(())
    }
    pub fn choices(&self, id: i64) -> Result<Vec<(String, String)>> {
        let mut q = self
            .0
            .prepare("SELECT group_name,node FROM choices WHERE profile=?1")?;
        let rows = q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn update_resume_is_one_shot_and_version_bound() -> Result<()> {
        let db = Store::temporary_db()?;
        db.set_last_session(SessionState::Tun)?;
        db.mark_update("0.1.8")?;
        let db = Store::initialize(db.0, true)?;
        assert!(db.take_update("0.1.8")?);
        assert_eq!(db.last_session()?, SessionState::Tun);
        assert!(!db.take_update("0.1.8")?);
        db.mark_update("0.1.8")?;
        assert!(!db.take_update("0.1.7")?);
        assert!(!db.take_update("0.1.8")?);
        db.mark_update("0.1.8")?;
        db.0.execute("UPDATE update_resume SET created=unixepoch()-1801", [])?;
        assert!(!db.take_update("0.1.8")?);
        Ok(())
    }
    #[test]
    fn last_session_defaults_to_stopped_on_upgrade_and_tracks_changes() -> Result<()> {
        let old = Store::temporary_db()?;
        old.set_close_action("exit")?;
        old.0.execute("DROP TABLE last_session", [])?;
        let mut db = Store::initialize(old.0, true)?;
        assert_eq!(db.close_action()?, "exit");
        assert_eq!(db.last_session()?, SessionState::Stopped);
        for state in [
            SessionState::SystemProxy,
            SessionState::Tun,
            SessionState::Core,
            SessionState::Stopped,
        ] {
            db.set_last_session(state)?;
            db = Store::initialize(db.0, true)?;
            assert_eq!(db.last_session()?, state);
        }
        Ok(())
    }

    #[test]
    fn tun_upgrade_preserves_existing_proxy_and_enforces_exclusivity() -> Result<()> {
        let old = Store::temporary_db()?;
        old.0.execute_batch(
            "ALTER TABLE last_session DROP COLUMN tun;
             UPDATE last_session SET core_running=1,system_proxy=1;",
        )?;
        let db = Store::initialize(old.0, true)?;
        assert_eq!(db.last_session()?, SessionState::SystemProxy);
        assert!(db.0.execute("UPDATE last_session SET tun=1", []).is_err());
        db.set_last_session(SessionState::Stopped)?;
        assert!(db.0.execute("UPDATE last_session SET tun=1", []).is_err());
        Ok(())
    }

    #[test]
    fn upgrade_preserves_active_subscription_and_selection() -> Result<()> {
        let original = Store::temporary_db()?;
        let cfg = profile::normalize(profile::BASE)?;
        let url = "https://example.invalid/sub";
        original.add("测试订阅", &cfg, Some(url))?;
        original.choose(2, "手选", "DIRECT")?;
        // Reproduce the old in-memory schema, which had no preferences table.
        original.0.execute_batch(
            "UPDATE settings SET active=2, mode='global', port=17890; DROP TABLE preferences;",
        )?;
        let updated = Store::initialize(original.0, true)?;
        assert_eq!(updated.close_action()?, "tray");
        updated.set_close_action("exit")?;
        let next = Store::initialize(updated.0, true)?;
        assert_eq!(next.close_action()?, "exit");
        assert_eq!(next.settings()?, (17890, "global".into(), 2));
        assert_eq!(next.address(2)?, url);
        assert_eq!(next.config(2)?, cfg);
        assert_eq!(
            next.choices(2)?,
            vec![("手选".to_owned(), "DIRECT".to_owned())]
        );
        Ok(())
    }
    #[test]
    fn close_action_persists_and_rejects_invalid_values() -> Result<()> {
        let s = Store::temporary_db()?;
        assert_eq!(s.close_action()?, "tray");
        s.set_close_action("exit")?;
        let s = Store::initialize(s.0, true)?;
        assert_eq!(s.close_action()?, "exit");
        assert!(s.set_close_action("delete").is_err());
        assert_eq!(s.close_action()?, "exit");
        s.set_close_action("tray")?;
        assert_eq!(s.close_action()?, "tray");
        Ok(())
    }
    #[test]
    fn rename_preserves_data_time_and_choices() -> Result<()> {
        let db = Store::temporary_db()?;
        let cfg = profile::normalize(profile::BASE)?;
        db.add("旧名", &cfg, Some("https://example.invalid/sample"))?;
        db.add("本地", &cfg, None)?;
        db.choose(2, "Office", "DIRECT")?;
        db.0.execute("UPDATE profiles SET updated=42 WHERE id=2", [])?;
        db.0.execute("UPDATE settings SET active=2", [])?;
        for bad in ["   ", "本地", "bad\nname", &"X".repeat(61)] {
            assert!(db.rename(2, bad).is_err());
        }
        assert!(db.rename(1, "覆盖内置").is_err());
        assert!(db.rename(55, "missing").is_err());
        assert!(db
            .replace_subscription(3, "本地", "https://example.invalid/a", &cfg)
            .is_err());
        db.rename(2, "  家中  ")?;
        db.rename(3, "备用")?;
        let list = db.list()?;
        assert_eq!(list[1]["name"], "家中");
        assert_eq!(list[1]["updated"], 42);
        assert_eq!(list[0]["name"], "备用");
        assert_eq!(db.address(2)?, "https://example.invalid/sample");
        assert_eq!(db.settings()?.2, 2);
        assert_eq!(db.config(2)?, cfg);
        assert_eq!(db.choices(2)?[0].1, "DIRECT");
        Ok(())
    }
    #[test]
    fn temporary_db_never_persists() {
        let db = Store::temporary_db().unwrap();
        assert!(db.temporary());
        assert_eq!(db.0.path(), Some(""));
        assert_eq!(
            db.0.query_row("PRAGMA temp_store", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            2
        );
        assert_eq!(db.config(1).unwrap()["rules"][0], "MATCH,DIRECT");
    }
    #[test]
    fn refresh_and_delete_preserve_other_profiles() {
        let db = Store::temporary_db().unwrap();
        let original = profile::normalize(profile::BASE).unwrap();
        db.add("sample", &original, Some("https://example.org/config"))
            .unwrap();
        db.choose(2, "办公", "DIRECT").unwrap();
        let replacement = profile::normalize("rules: ['MATCH,REJECT']").unwrap();
        db.update(2, &replacement).unwrap();
        assert_eq!(db.config(2).unwrap(), replacement);
        assert_eq!(db.config(1).unwrap(), original);
        assert_eq!(db.address(2).unwrap(), "https://example.org/config");
        db.0.execute("DELETE FROM profiles WHERE id=2", []).unwrap();
        assert!(db.choices(2).unwrap().is_empty());
        assert!(db.update(1, &replacement).is_err());
        assert_eq!(db.list().unwrap().len(), 1);
    }
    #[test]
    fn profile_storage() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let v = profile::normalize(profile::BASE).unwrap();
        store
            .add("test", &v, Some("https://example.org/profile"))
            .unwrap();
        assert_eq!(store.address(2).unwrap(), "https://example.org/profile");
        assert_eq!(store.config(2).unwrap(), v);
        assert_eq!(store.settings().unwrap().2, 1);
        assert!(store.add("test", &v, None).is_err());
        assert!(!serde_json::to_string(&store.list().unwrap())
            .unwrap()
            .contains("https://"));
    }
}
