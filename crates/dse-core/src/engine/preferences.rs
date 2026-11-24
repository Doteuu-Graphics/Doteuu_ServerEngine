//! 화면 환경설정. 데스크톱 배포판은 실행마다 API 포트가 바뀌어
//! 브라우저 저장소가 유지되지 않으므로 엔진 설정에 저장한다.

use serde::Deserialize;

use super::Engine;
use crate::{
    CoreResult, Principal,
    authz::{Access, authorize},
    config::{PlayerListView, ServerListView, ThemePreference, UiPreferences},
};

/// 바꿀 항목만 보낸다 (없는 항목은 그대로 유지)
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateUiPreferences {
    #[serde(default)]
    pub theme: Option<ThemePreference>,
    #[serde(default)]
    pub server_view: Option<ServerListView>,
    #[serde(default)]
    pub player_view: Option<PlayerListView>,
}

impl Engine {
    pub fn ui_preferences(&self, who: &Principal) -> CoreResult<UiPreferences> {
        authorize(who, Access::Read)?;
        Ok(self.config.read().expect("config lock").ui)
    }

    pub fn update_ui_preferences(
        &self,
        who: &Principal,
        update: UpdateUiPreferences,
    ) -> CoreResult<UiPreferences> {
        authorize(who, Access::Manage)?;
        let mut config = self.config.write().expect("config lock");
        let mut prefs = config.ui;
        if let Some(theme) = update.theme {
            prefs.theme = theme;
        }
        if let Some(view) = update.server_view {
            prefs.server_view = view;
        }
        if let Some(view) = update.player_view {
            prefs.player_view = view;
        }
        if config.ui != prefs {
            let mut next = config.clone();
            next.ui = prefs;
            next.save(&self.data_root.config_file())?;
            *config = next;
        }
        Ok(prefs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CoreError, DataRoot, DataRootMode};

    #[test]
    fn preferences_merge_and_survive_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        let who = Principal::LocalUi;

        let engine = Engine::open(root.clone()).unwrap();
        let initial = engine.ui_preferences(&who).unwrap();
        assert_eq!(initial.theme, ThemePreference::System);
        assert_eq!(initial.server_view, ServerListView::List);

        engine
            .update_ui_preferences(
                &who,
                UpdateUiPreferences {
                    theme: Some(ThemePreference::Light),
                    server_view: None,
                    player_view: None,
                },
            )
            .unwrap();
        // 한 항목만 바꿔도 다른 항목은 유지된다
        let merged = engine
            .update_ui_preferences(
                &who,
                UpdateUiPreferences {
                    theme: None,
                    server_view: Some(ServerListView::Icon),
                    player_view: Some(PlayerListView::Gallery),
                },
            )
            .unwrap();
        assert_eq!(merged.theme, ThemePreference::Light);

        let engine = Engine::open(root).unwrap();
        let saved = engine.ui_preferences(&who).unwrap();
        assert_eq!(saved.theme, ThemePreference::Light);
        assert_eq!(saved.server_view, ServerListView::Icon);
        assert_eq!(saved.player_view, PlayerListView::Gallery);

        let agent = Principal::Agent { token_id: "t".into() };
        assert!(matches!(
            engine.update_ui_preferences(&agent, UpdateUiPreferences::default()),
            Err(CoreError::PermissionDenied)
        ));
    }
}
