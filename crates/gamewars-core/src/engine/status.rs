use super::{ControlState, EngineStatusSnapshot, GameWarsEngine, IpcStatusSnapshot};
use crate::feed::{IpcCatalog, SwipeFeedMachine};
use crate::saves::derive_save_namespace;
use std::sync::Arc;

type JsonSnapshot = EngineStatusSnapshot<Option<Arc<IpcCatalog>>>;

impl GameWarsEngine {
    pub fn status_snapshot(&self) -> EngineStatusSnapshot {
        self.build_status(&self.control.lock(), |feed| {
            feed.catalog_entries().collect()
        })
    }

    pub fn ipc_status_snapshot(&self) -> IpcStatusSnapshot {
        self.build_status(&self.control.lock(), |feed| {
            feed.shared_catalog().entries.clone()
        })
    }

    fn build_status<C>(
        &self,
        ctrl: &ControlState,
        catalog: impl FnOnce(&SwipeFeedMachine) -> C,
    ) -> EngineStatusSnapshot<C> {
        let origin = ctrl.api_client.origin().to_string();
        let principal = ctrl.session.as_ref().map(|s| s.principal.clone());
        // 切换账号或来源会撤销票据并递增代际，只复用当前代际的命名空间。
        let save_namespace = ctrl
            .feed
            .active_ticket()
            .filter(|t| t.auth_generation == ctrl.auth_generation)
            .map(|t| t.save_namespace.clone())
            .unwrap_or_else(|| derive_save_namespace(&origin, principal.as_deref()));
        EngineStatusSnapshot {
            api_origin: origin,
            platform: self.platform.clone(),
            authenticated_principal: principal,
            auth_generation: ctrl.auth_generation,
            save_namespace,
            play_mode_io_locked: self.is_play_io_locked(),
            cache: self.storage.stats(self.saves.total_save_count()),
            feed: ctrl.feed.snapshot(),
            catalog: catalog(&ctrl.feed),
        }
    }

    fn json_snapshot(&self, ctrl: &ControlState) -> JsonSnapshot {
        self.build_status(ctrl, |feed| Some(feed.shared_catalog().clone()))
    }

    /// 输出紧凑 JSON，复用同一目录的编码。动态字段和目录引用在同一次加锁中取得。
    pub fn ipc_status_json(&self) -> serde_json::Result<String> {
        let snapshot = self.json_snapshot(&self.control.lock());
        encode_status(snapshot)
    }

    /// 在切换状态的同一把锁下只取一次快照，释放锁后再编码。
    pub fn enter_play_status_json(&self, full_campaign: bool) -> serde_json::Result<String> {
        let snapshot = self.json_snapshot(&self.begin_play(full_campaign));
        encode_status(snapshot)
    }

    pub fn exit_play_status_json(&self, session_id: Option<&str>) -> serde_json::Result<String> {
        let snapshot = self.json_snapshot(&self.finish_play(session_id));
        encode_status(snapshot)
    }
}

fn encode_status(mut snapshot: JsonSnapshot) -> serde_json::Result<String> {
    let catalog = snapshot.catalog.take().expect("catalog supplied above");

    // 只替换末字段的固定 null，不搜索用户文本。布局变化时回退到完整的类型化序列化。
    // 不对独立 FFI 开启 raw_value，避免改变任意存档对象的反序列化语义。
    let mut json = serde_json::to_string(&snapshot)?;
    if json.ends_with(r#""catalog":null}"#) {
        if let Ok(encoded) = catalog
            .json
            .get_or_init(|| serde_json::to_string(&catalog.entries))
        {
            json.truncate(json.len() - "null}".len());
            json.reserve(encoded.len() + 1);
            json.push_str(encoded);
            json.push('}');
            return Ok(json);
        }
    }
    snapshot.catalog = Some(catalog);
    serde_json::to_string(&snapshot)
}

#[test]
fn play_json_matches_transition_and_keeps_sessions_isolated() {
    use crate::feed::LaunchMode;
    let data = tempfile::tempdir().unwrap();
    let engine = GameWarsEngine::new(data.path(), 64 << 20, "pc", None).unwrap();
    let check = |json: String| {
        let status = engine.status_snapshot();
        assert_eq!(json, serde_json::to_string(&status).unwrap());
        assert_eq!(
            status.save_namespace,
            derive_save_namespace(
                &status.api_origin,
                status.authenticated_principal.as_deref()
            )
        );
        status
    };
    let empty = check(engine.enter_play_status_json(false).unwrap());
    assert!(!empty.play_mode_io_locked);
    assert!(empty.feed.active_ticket.is_none());
    let sample =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sky-blade-bastion");
    let game = engine.import_local_sample_dir(&sample).unwrap();
    engine.load_feed_items(vec![game]);
    engine.set_bearer_token("alice".into(), false).unwrap();
    let slice = check(engine.enter_play_status_json(false).unwrap());
    assert!(slice.play_mode_io_locked);
    let first = slice.feed.active_ticket.unwrap();
    assert_eq!(first.mode, LaunchMode::Slice);
    assert!(!first.preset_path.is_empty());
    assert_eq!(first.save_namespace, slice.save_namespace);
    let full = check(engine.enter_play_status_json(true).unwrap());
    let second = full.feed.active_ticket.as_ref().unwrap();
    assert_eq!(second.mode, LaunchMode::Full);
    assert_ne!(first.session_id, second.session_id);
    assert_ne!(first.boot_token, second.boot_token);
    let stale = check(
        engine
            .exit_play_status_json(Some(&first.session_id))
            .unwrap(),
    );
    assert_eq!(stale, full);
    let back = check(
        engine
            .exit_play_status_json(Some(&second.session_id))
            .unwrap(),
    );
    assert!(!back.play_mode_io_locked);
    assert!(back.feed.active_ticket.is_none());
    assert!(engine.pending_prewarm_count() > 0);
    engine.enter_play_status_json(false).unwrap();
    engine.set_bearer_token("bob".into(), false).unwrap();
    let switched = check(engine.ipc_status_json().unwrap());
    assert!(switched.feed.active_ticket.is_none());
    assert_ne!(switched.save_namespace, first.save_namespace);
}
