//! The MCP tool handler.
//!
//! Every tool is a compiled function with fixed behaviour. The handler holds only the
//! driving ports plus the tool allowlist; it performs no I/O itself.

use std::collections::BTreeSet;
use std::sync::Arc;

use gilfoyle_core::{
    ContainerActionOutcome, ContainerFilter, ContainerList, ContainerState, ContainerStatus,
    DiskAdmin, DiskUsage, DockerAdmin, HostAdmin, LoadAndMemory, PackageAdmin, PackageFilter,
    PackageList, PathAdmin, PathStatus, RebootAdmin, RebootStatus, RefreshReport, Severity,
    SystemAdmin, SystemdAdmin, UnitActionOutcome, UnitFilter, UnitList, UnitStatus, UnitType,
    UpdateFilter, UpdateList, UpgradePlan, UpgradeReport, UptimeReport,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ListToolsResult, PaginatedRequestParams, ResultType,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;

/// Default number of units returned by `list_units`.
const DEFAULT_LIST_LIMIT: usize = 100;

/// Default number of entries returned by the package tools.
const DEFAULT_PACKAGES_LIMIT: usize = 200;

/// Default number of containers returned by `list_containers`.
const DEFAULT_CONTAINERS_LIMIT: usize = 100;

/// Parameters of `list_units`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListUnitsParams {
    /// Only return units in this active state (for example `active`, `inactive`, `failed`).
    #[serde(default)]
    active_state: Option<String>,
    /// Only return units whose name contains this substring (case-insensitive).
    #[serde(default)]
    name_contains: Option<String>,
    /// Only return units of this type (`service`, `socket`, `timer`, `mount`, ...).
    #[serde(default)]
    unit_type: Option<String>,
    /// Maximum number of units to return. Defaults to 100.
    #[serde(default)]
    limit: Option<usize>,
}

impl ListUnitsParams {
    fn into_filter(self) -> Result<UnitFilter, String> {
        let unit_type = match self.unit_type {
            Some(value) => Some(UnitType::parse(&value).map_err(|error| error.to_string())?),
            None => None,
        };
        Ok(UnitFilter {
            active_state: self.active_state,
            name_contains: self.name_contains,
            unit_type,
            limit: Some(self.limit.unwrap_or(DEFAULT_LIST_LIMIT)),
        })
    }
}

/// Parameters of `unit_status`, `start_unit` and `stop_unit`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UnitNameParams {
    /// The unit name, with or without its type suffix (for example `nginx` or `nginx.service`).
    name: String,
}

/// Parameters of `list_packages`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListPackagesParams {
    /// Only return packages whose name contains this substring (case-insensitive).
    #[serde(default)]
    name_contains: Option<String>,
    /// Maximum number of packages to return. Defaults to 200.
    #[serde(default)]
    limit: Option<usize>,
}

impl ListPackagesParams {
    fn into_filter(self) -> PackageFilter {
        PackageFilter {
            name_contains: self.name_contains,
            limit: Some(self.limit.unwrap_or(DEFAULT_PACKAGES_LIMIT)),
        }
    }
}

/// Parameters of `list_updates`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListUpdatesParams {
    /// Only return updates at or above this severity (`low`, `medium`, `high`, `critical`).
    #[serde(default)]
    min_severity: Option<String>,
    /// Maximum number of updates to return. Defaults to 200.
    #[serde(default)]
    limit: Option<usize>,
}

impl ListUpdatesParams {
    fn into_filter(self) -> Result<UpdateFilter, String> {
        let min_severity = match self.min_severity {
            Some(value) => Some(Severity::parse(&value).map_err(|error| error.to_string())?),
            None => None,
        };
        Ok(UpdateFilter {
            min_severity,
            limit: Some(self.limit.unwrap_or(DEFAULT_PACKAGES_LIMIT)),
        })
    }
}

/// Parameters of `refresh_package_cache`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RefreshParams {
    /// Reload the repositories even if the cached metadata looks fresh. Defaults to true.
    #[serde(default = "default_true")]
    force: bool,
}

fn default_true() -> bool {
    true
}

/// Parameters of `preview_upgrade` and `upgrade_packages`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UpgradeParams {
    /// Restrict the upgrade to this package, by exact name. Absent upgrades every
    /// package that has an update; a name with no available update changes nothing.
    #[serde(default)]
    package: Option<String>,
}

/// Parameters of `list_containers`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListContainersParams {
    /// Only return containers in this lifecycle state
    /// (`created`, `running`, `paused`, `restarting`, `removing`, `exited`, `dead`).
    #[serde(default)]
    state: Option<String>,
    /// Only return containers whose name contains this substring (case-insensitive).
    #[serde(default)]
    name_contains: Option<String>,
    /// Maximum number of containers to return. Defaults to 100.
    #[serde(default)]
    limit: Option<usize>,
}

impl ListContainersParams {
    fn into_filter(self) -> Result<ContainerFilter, String> {
        let state = match self.state {
            Some(value) => Some(ContainerState::parse(&value).map_err(|error| error.to_string())?),
            None => None,
        };
        Ok(ContainerFilter {
            state,
            name_contains: self.name_contains,
            limit: Some(self.limit.unwrap_or(DEFAULT_CONTAINERS_LIMIT)),
        })
    }
}

/// Parameters of `container_status`, `start_container`, `stop_container` and
/// `restart_container`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ContainerRefParams {
    /// The container name or id.
    container: String,
}

/// Parameters of `path_status`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PathParams {
    /// The absolute path to inspect; it must be allowed by `[paths] allow`.
    path: String,
}

/// Turn a start/stop outcome into a tool result, marking a non-`done` job as an error.
fn outcome_result(outcome: UnitActionOutcome) -> Result<Json<UnitActionOutcome>, String> {
    if outcome.job_result.is_success() {
        Ok(Json(outcome))
    } else {
        Err(format!(
            "job for `{}` did not succeed: {} ({} -> {})",
            outcome.unit,
            outcome.job_result.result,
            outcome.active_state_before,
            outcome.active_state_after
        ))
    }
}

/// The gilfoyle MCP server.
#[derive(Clone)]
pub struct GilfoyleServer {
    admin: Arc<dyn SystemAdmin>,
    host: Arc<dyn HostAdmin>,
    disk: Arc<dyn DiskAdmin>,
    reboot: Arc<dyn RebootAdmin>,
    paths: Arc<dyn PathAdmin>,
    systemd: Arc<dyn SystemdAdmin>,
    packages: Arc<dyn PackageAdmin>,
    docker: Arc<dyn DockerAdmin>,
    enabled_tools: Option<BTreeSet<String>>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl GilfoyleServer {
    /// Build a server over the given driving ports and tool allowlist.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        admin: Arc<dyn SystemAdmin>,
        host: Arc<dyn HostAdmin>,
        disk: Arc<dyn DiskAdmin>,
        reboot: Arc<dyn RebootAdmin>,
        paths: Arc<dyn PathAdmin>,
        systemd: Arc<dyn SystemdAdmin>,
        packages: Arc<dyn PackageAdmin>,
        docker: Arc<dyn DockerAdmin>,
        enabled_tools: Option<BTreeSet<String>>,
    ) -> Self {
        Self {
            admin,
            host,
            disk,
            reboot,
            paths,
            systemd,
            packages,
            docker,
            enabled_tools,
            tool_router: Self::tool_router(),
        }
    }

    fn is_enabled(&self, name: &str) -> bool {
        match &self.enabled_tools {
            Some(enabled) => enabled.contains(name),
            None => true,
        }
    }

    /// Return the uptime of the host machine.
    #[tool(
        description = "Return the uptime of the host machine",
        annotations(read_only_hint = true)
    )]
    async fn get_uptime(&self) -> Result<Json<UptimeReport>, String> {
        self.admin.uptime().map(Json).map_err(|e| e.to_string())
    }

    /// Return the load average and memory usage of the host machine.
    #[tool(
        description = "Return the load average and memory usage of the host machine",
        annotations(read_only_hint = true)
    )]
    async fn get_load_and_memory(&self) -> Result<Json<LoadAndMemory>, String> {
        self.host
            .load_and_memory()
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Return the disk usage of the configured mount points.
    #[tool(
        description = "Return the disk usage of the configured mount points ([host] disks)",
        annotations(read_only_hint = true)
    )]
    async fn get_disk_usage(&self) -> Result<Json<DiskUsage>, String> {
        let filesystems = self.disk.disk_usage().map_err(|error| error.to_string())?;
        Ok(Json(DiskUsage { filesystems }))
    }

    /// Report whether the host needs a reboot.
    #[tool(
        description = "Report whether the host needs a reboot (from /run/reboot-required on Debian-family hosts; unknown elsewhere)",
        annotations(read_only_hint = true)
    )]
    async fn get_reboot_status(&self) -> Result<Json<RebootStatus>, String> {
        self.reboot
            .reboot_status()
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Return the metadata of one allowed path.
    #[tool(
        description = "Return the metadata of one path allowed by [paths] allow (never the contents)",
        annotations(read_only_hint = true)
    )]
    async fn path_status(
        &self,
        Parameters(params): Parameters<PathParams>,
    ) -> Result<Json<PathStatus>, String> {
        self.paths
            .path_status(&params.path)
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// List systemd units.
    #[tool(
        description = "List systemd units, optionally filtered by active state, name or type",
        annotations(read_only_hint = true)
    )]
    async fn list_units(
        &self,
        Parameters(params): Parameters<ListUnitsParams>,
    ) -> Result<Json<UnitList>, String> {
        let filter = params.into_filter()?;
        let units = self
            .systemd
            .list_units(&filter)
            .await
            .map_err(|error| error.to_string())?;
        Ok(Json(UnitList { units }))
    }

    /// Show the status of one systemd unit.
    #[tool(
        description = "Show the detailed status of one systemd unit",
        annotations(read_only_hint = true)
    )]
    async fn unit_status(
        &self,
        Parameters(params): Parameters<UnitNameParams>,
    ) -> Result<Json<UnitStatus>, String> {
        self.systemd
            .unit_status(&params.name)
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Start a managed systemd unit.
    #[tool(
        description = "Start a systemd unit (only units listed in [systemd] manage_units)",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn start_unit(
        &self,
        Parameters(params): Parameters<UnitNameParams>,
    ) -> Result<Json<UnitActionOutcome>, String> {
        let outcome = self
            .systemd
            .start_unit(&params.name)
            .await
            .map_err(|error| error.to_string())?;
        outcome_result(outcome)
    }

    /// Stop a managed systemd unit.
    #[tool(
        description = "Stop a systemd unit (only units listed in [systemd] manage_units)",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn stop_unit(
        &self,
        Parameters(params): Parameters<UnitNameParams>,
    ) -> Result<Json<UnitActionOutcome>, String> {
        let outcome = self
            .systemd
            .stop_unit(&params.name)
            .await
            .map_err(|error| error.to_string())?;
        outcome_result(outcome)
    }

    /// List installed packages.
    #[tool(
        description = "List installed packages and their versions",
        annotations(read_only_hint = true)
    )]
    async fn list_packages(
        &self,
        Parameters(params): Parameters<ListPackagesParams>,
    ) -> Result<Json<PackageList>, String> {
        self.packages
            .list_packages(&params.into_filter())
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// List available updates.
    #[tool(
        description = "List available package updates",
        annotations(read_only_hint = true)
    )]
    async fn list_updates(
        &self,
        Parameters(params): Parameters<ListUpdatesParams>,
    ) -> Result<Json<UpdateList>, String> {
        let filter = params.into_filter()?;
        self.packages
            .list_updates(&filter)
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Preview an upgrade without applying it.
    #[tool(
        description = "Preview what upgrading would do, without applying it (optionally restricted to one package by exact name)",
        annotations(read_only_hint = true)
    )]
    async fn preview_upgrade(
        &self,
        Parameters(params): Parameters<UpgradeParams>,
    ) -> Result<Json<UpgradePlan>, String> {
        self.packages
            .preview_upgrade(params.package.as_deref())
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Refresh the package metadata cache.
    #[tool(
        description = "Refresh the package metadata cache (only when [packagekit] allow includes refresh)",
        annotations(idempotent_hint = true)
    )]
    async fn refresh_package_cache(
        &self,
        Parameters(params): Parameters<RefreshParams>,
    ) -> Result<Json<RefreshReport>, String> {
        self.packages
            .refresh_packages(params.force)
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Apply available upgrades.
    #[tool(
        description = "Apply available package upgrades (only when [packagekit] allow includes upgrade; optionally restricted to one package by exact name)",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn upgrade_packages(
        &self,
        Parameters(params): Parameters<UpgradeParams>,
    ) -> Result<Json<UpgradeReport>, String> {
        self.packages
            .upgrade_packages(params.package.as_deref())
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// List Docker containers.
    #[tool(
        description = "List Docker containers, optionally filtered by state or name",
        annotations(read_only_hint = true)
    )]
    async fn list_containers(
        &self,
        Parameters(params): Parameters<ListContainersParams>,
    ) -> Result<Json<ContainerList>, String> {
        let filter = params.into_filter()?;
        let containers = self
            .docker
            .list_containers(&filter)
            .await
            .map_err(|error| error.to_string())?;
        Ok(Json(ContainerList { containers }))
    }

    /// Show the status of one Docker container.
    #[tool(
        description = "Show the detailed status of one Docker container",
        annotations(read_only_hint = true)
    )]
    async fn container_status(
        &self,
        Parameters(params): Parameters<ContainerRefParams>,
    ) -> Result<Json<ContainerStatus>, String> {
        self.docker
            .container_status(&params.container)
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Start a managed Docker container.
    #[tool(
        description = "Start a Docker container (only containers listed in [docker] manage_containers)",
        annotations(idempotent_hint = true)
    )]
    async fn start_container(
        &self,
        Parameters(params): Parameters<ContainerRefParams>,
    ) -> Result<Json<ContainerActionOutcome>, String> {
        self.docker
            .start_container(&params.container)
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Stop a managed Docker container.
    #[tool(
        description = "Stop a Docker container (only containers listed in [docker] manage_containers)",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn stop_container(
        &self,
        Parameters(params): Parameters<ContainerRefParams>,
    ) -> Result<Json<ContainerActionOutcome>, String> {
        self.docker
            .stop_container(&params.container)
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Restart a managed Docker container.
    #[tool(
        description = "Restart a Docker container (only containers listed in [docker] manage_containers)",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn restart_container(
        &self,
        Parameters(params): Parameters<ContainerRefParams>,
    ) -> Result<Json<ContainerActionOutcome>, String> {
        self.docker
            .restart_container(&params.container)
            .await
            .map(Json)
            .map_err(|error| error.to_string())
    }
}

#[tool_handler(
    name = "gilfoyle",
    instructions = "Administer a Linux host: read the uptime, load average, memory and disk usage, whether a reboot is pending, inspect the metadata of allowed paths, inspect systemd units, start or stop allowlisted units, inspect Docker containers and start, stop or restart allowlisted ones, and inspect or upgrade packages (never install or remove)."
)]
impl ServerHandler for GilfoyleServer {
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self
            .tool_router
            .list_all()
            .into_iter()
            .filter(|tool| self.is_enabled(&tool.name))
            .collect();
        Ok(ListToolsResult {
            result_type: Some(ResultType::COMPLETE),
            tools,
            meta: None,
            next_cursor: None,
            ttl_ms: None,
            cache_scope: None,
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if !self.is_enabled(&request.name) {
            return Err(ErrorData::invalid_params(
                format!("tool `{}` is not enabled", request.name),
                None,
            ));
        }
        let context = ToolCallContext::new(self, request, context);
        self.tool_router.call(context).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_packages_filter_defaults_the_limit() {
        let filter = ListPackagesParams {
            name_contains: Some("nginx".to_string()),
            limit: None,
        }
        .into_filter();
        assert_eq!(filter.name_contains.as_deref(), Some("nginx"));
        assert_eq!(filter.limit, Some(DEFAULT_PACKAGES_LIMIT));

        let filter = ListPackagesParams {
            name_contains: None,
            limit: Some(5),
        }
        .into_filter();
        assert_eq!(filter.name_contains, None);
        assert_eq!(filter.limit, Some(5));
    }

    #[test]
    fn list_updates_filter_parses_and_rejects_severity() {
        let filter = ListUpdatesParams {
            min_severity: Some("high".to_string()),
            limit: None,
        }
        .into_filter()
        .unwrap();
        assert_eq!(filter.min_severity, Some(Severity::High));
        assert_eq!(filter.limit, Some(DEFAULT_PACKAGES_LIMIT));

        assert!(
            ListUpdatesParams {
                min_severity: Some("nope".to_string()),
                limit: None,
            }
            .into_filter()
            .is_err()
        );
    }

    #[test]
    fn refresh_defaults_to_force() {
        assert!(default_true());
    }

    #[test]
    fn list_containers_filter_parses_state_and_defaults_the_limit() {
        let filter = ListContainersParams {
            state: Some("running".to_string()),
            name_contains: Some("web".to_string()),
            limit: None,
        }
        .into_filter()
        .unwrap();
        assert_eq!(filter.state, Some(ContainerState::Running));
        assert_eq!(filter.name_contains.as_deref(), Some("web"));
        assert_eq!(filter.limit, Some(DEFAULT_CONTAINERS_LIMIT));

        let filter = ListContainersParams {
            state: None,
            name_contains: None,
            limit: Some(5),
        }
        .into_filter()
        .unwrap();
        assert_eq!(filter.state, None);
        assert_eq!(filter.limit, Some(5));

        assert!(
            ListContainersParams {
                state: Some("nonsense".to_string()),
                name_contains: None,
                limit: None,
            }
            .into_filter()
            .is_err()
        );
    }
}
