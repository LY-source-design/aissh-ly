// repository::config_yml：基于 yml 文件的 Agent 配置仓储
//
// 职责清单：
//   - load_manifest  — 读 agents.yml 清单
//   - load_single    — 读单个 agent yml（config: 外层 + kebab-case）
//   - YamlAgentConfigRepository — 实现 AgentConfigRepository trait，编排上面两步
//
// 后续新增数据源（如 SSH 信息读写）在 repository/ 下新建一个 rs 即可

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use domain::agent::{AgentConfig, AgentConfigRepository, AgentConfigWrapper, AgentManifest};
use tracing::info;

/// 从 yml 清单驱动加载 Agent 配置的仓储实现
pub struct YamlAgentConfigRepository {
    manifest_path: PathBuf,
}

impl YamlAgentConfigRepository {
    pub fn new(manifest_path: impl Into<PathBuf>) -> Self {
        Self {
            manifest_path: manifest_path.into(),
        }
    }

    /// 加载清单
    fn load_manifest(&self) -> Result<AgentManifest, Box<dyn std::error::Error + Send + Sync>> {
        let content = std::fs::read_to_string(&self.manifest_path).map_err(|e| {
            format!(
                "读取 agent 清单失败: path={:?}, err={}",
                self.manifest_path, e
            )
        })?;
        let manifest: AgentManifest = serde_yaml::from_str(&content)
            .map_err(|e| format!("解析 agent 清单 yml 失败: {}", e))?;
        Ok(manifest)
    }

    /// 加载单个 agent yml 文件（yml 根统一为 config: 外层包装）
    fn load_single(
        base_dir: &Path,
        file: &str,
    ) -> Result<AgentConfig, Box<dyn std::error::Error + Send + Sync>> {
        let path: PathBuf = base_dir.join(file);
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取 agent 配置失败: path={:?}, err={}", path, e))?;
        let wrapper: AgentConfigWrapper = serde_yaml::from_str(&content)
            .map_err(|e| format!("解析 agent 配置 yml 失败: path={:?}, err={}", path, e))?;
        Ok(wrapper.config)
    }
}

impl AgentConfigRepository for YamlAgentConfigRepository {
    fn load_all(
        &self,
    ) -> Result<HashMap<String, AgentConfig>, Box<dyn std::error::Error + Send + Sync>> {
        info!("📂 加载 agent 清单: {:?}", self.manifest_path);
        let manifest = self.load_manifest()?;
        info!("📋 清单声明 {} 个 agent:", manifest.agents.len());
        for entry in &manifest.agents {
            info!("   - id={}, file={}", entry.id, entry.file);
        }

        let base_dir = self
            .manifest_path
            .parent()
            .ok_or_else(|| "无法获取 manifest 所在目录".to_string())?;

        let mut result: HashMap<String, AgentConfig> = HashMap::new();
        for entry in manifest.agents {
            if result.contains_key(&entry.id) {
                return Err(format!(
                    "agent id 重复冲突: id={}, file={}",
                    entry.id, entry.file
                )
                .into());
            }
            let config = Self::load_single(base_dir, &entry.file)?;
            info!("✅ 已加载 agent[id={}] from {:?} (app_name={}, model={})",
                  entry.id, base_dir.join(&entry.file), config.app_name, config.module.chat_model.model);
            result.insert(entry.id, config);
        }

        info!("🎉 共加载 {} 个 agent 配置", result.len());
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("agent_config")
            .join("agents.yml")
    }

    /// 测试1：读取 agents.yml 清单
    #[test]
    fn test_load_manifest() {
        let repo = YamlAgentConfigRepository::new(manifest_path());
        let manifest = repo.load_manifest().expect("读取清单失败");
        println!("清单读取成功: {:?}", manifest.agents);
    }

    /// 测试2：读取完整 map + 打印
    #[test]
    fn test_load_agent_configs() {
        let repo = YamlAgentConfigRepository::new(manifest_path());
        let tables = repo.load_all().expect("读取失败");

        assert!(!tables.is_empty());

        println!("\n===== Agent Config Map =====");
        for (id, cfg) in &tables {
            println!("{:?} => app_name={}, model={}", id, cfg.app_name, cfg.module.chat_model.model);
        }
        println!("============================\n");
    }
}
