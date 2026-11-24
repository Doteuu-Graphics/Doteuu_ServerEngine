//! 비정상 종료 자동 재시작 설정과 취소 (M2-5, D-036)

use serde::{Deserialize, Serialize};

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::INSTANCE_FILE,
    runtime::recovery::{MAX_RESTARTS, RestartPolicy},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSettings {
    pub restart_on_crash: bool,
    pub max_restarts: u32,
}

impl Engine {
    pub fn run_settings(&self, who: &Principal, id: &InstanceId) -> CoreResult<RunSettings> {
        authorize(who, Access::Read)?;
        let instances = self.instances.read().expect("instances lock");
        let run = &instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?
            .manifest
            .run;
        Ok(RunSettings {
            restart_on_crash: run.restart_on_crash,
            max_restarts: run.max_restarts,
        })
    }

    /// 실행 중인 서버에도 바로 적용한다. 끄면 대기 중인 재시작도 취소한다.
    pub fn update_run_settings(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: RunSettings,
    ) -> CoreResult<RunSettings> {
        authorize(who, Access::Manage)?;
        if !(1..=MAX_RESTARTS).contains(&req.max_restarts) {
            return Err(CoreError::InvalidInput(format!(
                "max restarts must be 1-{MAX_RESTARTS}"
            )));
        }
        {
            let mut instances = self.instances.write().expect("instances lock");
            let record = instances
                .get_mut(id)
                .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
            let mut manifest = record.manifest.clone();
            manifest.run.restart_on_crash = req.restart_on_crash;
            manifest.run.max_restarts = req.max_restarts;
            manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
            record.manifest = manifest;
        }
        self.runtime(id)
            .set_restart_policy(RestartPolicy::new(req.restart_on_crash, req.max_restarts));
        self.admin_log(who, id, "server.run_settings", serde_json::to_value(req).unwrap_or_default());
        Ok(req)
    }

    /// 대기 중인 자동 재시작을 취소하거나, 멈춘 뒤의 안내를 닫는다.
    pub fn cancel_recovery(&self, who: &Principal, id: &InstanceId) -> CoreResult<()> {
        authorize(who, Access::Operate)?;
        self.get_instance(who, id)?;
        self.runtime(id).cancel_recovery();
        self.admin_log(who, id, "server.recovery_cancel", serde_json::Value::Null);
        Ok(())
    }
}
