use async_trait::async_trait;

use crate::{
    AppError, Container, ContainerActionOutcome, ContainerFilter, ContainerIdentity, ContainerRef,
    ContainerStatus, DiskError, DockerError, FilesystemUsage, LoadAndMemory, LoadAverage, Memory,
    PackageError, PackageFilter, PackageList, PathError, PathRef, PathStatus, RebootError,
    RebootStatus, RefreshReport, SystemError, SystemdError, Unit, UnitActionOutcome, UnitFilter,
    UnitName, UnitStatus, UpdateFilter, UpdateList, UpgradePlan, UpgradeReport, Uptime,
    UptimeReport,
};

/// Outbound (driven) port: a source of host uptime.
///
/// Implemented by adapters in `gilfoyle-system`.
pub trait UptimeSource: Send + Sync {
    /// Read the current host uptime.
    fn uptime(&self) -> Result<Uptime, SystemError>;
}

/// Inbound (driving) port: the uptime operation gilfoyle exposes.
pub trait SystemAdmin: Send + Sync {
    /// Read the current host uptime, ready to be rendered to a client.
    fn uptime(&self) -> Result<UptimeReport, AppError>;
}

/// Outbound (driven) port: a source of the host load average.
///
/// Implemented by adapters in `gilfoyle-host`.
pub trait LoadSource: Send + Sync {
    /// Read the current host load average.
    fn load_average(&self) -> Result<LoadAverage, SystemError>;
}

/// Outbound (driven) port: a source of host memory usage.
///
/// Implemented by adapters in `gilfoyle-host`.
pub trait MemorySource: Send + Sync {
    /// Read the current host memory usage.
    fn memory(&self) -> Result<Memory, SystemError>;
}

/// Inbound (driving) port: the host metrics gilfoyle exposes.
pub trait HostAdmin: Send + Sync {
    /// Read the load average and memory usage, ready to be rendered.
    fn load_and_memory(&self) -> Result<LoadAndMemory, AppError>;
}

/// Outbound (driven) port: usage of the configured mount points.
///
/// Implemented by the disk adapter in `gilfoyle-host`.
pub trait DiskSource: Send + Sync {
    /// Report usage for every configured mount point, in configuration order.
    fn disk_usage(&self) -> Result<Vec<FilesystemUsage>, DiskError>;
}

/// Inbound (driving) port: the disk usage gilfoyle exposes.
pub trait DiskAdmin: Send + Sync {
    /// Report usage for every configured mount point.
    fn disk_usage(&self) -> Result<Vec<FilesystemUsage>, AppError>;
}

/// Outbound (driven) port: metadata of one allowlisted path.
///
/// Implemented by the path adapter in `gilfoyle-path`.
pub trait PathSource: Send + Sync {
    /// Read the metadata of one path.
    fn stat(&self, path: &PathRef) -> Result<PathStatus, PathError>;
}

/// Inbound (driving) port: the path metadata gilfoyle exposes.
///
/// The path is taken as a raw string, normalised here, and checked against the
/// allowlist before reaching the adapter.
pub trait PathAdmin: Send + Sync {
    /// Read the metadata of one allowed path.
    fn path_status(&self, path: &str) -> Result<PathStatus, AppError>;
}

/// Outbound (driven) port: whether the host needs a reboot.
///
/// Implemented by the reboot adapter in `gilfoyle-host`.
pub trait RebootSource: Send + Sync {
    /// Read whether the host reports a pending reboot.
    fn reboot_status(&self) -> Result<RebootStatus, RebootError>;
}

/// Inbound (driving) port: the reboot verdict gilfoyle exposes.
///
/// The read is open: it touches only fixed, well-known files and discloses
/// neither host contents nor configuration.
pub trait RebootAdmin: Send + Sync {
    /// Read whether the host reports a pending reboot, ready to be rendered.
    fn reboot_status(&self) -> Result<RebootStatus, AppError>;
}

/// Outbound (driven) port: read-only access to systemd units.
///
/// Implemented by the systemd adapter in `gilfoyle-systemd`.
#[async_trait]
pub trait ServiceCatalog: Send + Sync {
    /// List units matching a filter.
    async fn list_units(&self, filter: &UnitFilter) -> Result<Vec<Unit>, SystemdError>;
    /// Read the detailed status of one unit.
    async fn unit_status(&self, name: &UnitName) -> Result<UnitStatus, SystemdError>;
}

/// Outbound (driven) port: start and stop systemd units.
///
/// Implemented by the systemd adapter in `gilfoyle-systemd`.
#[async_trait]
pub trait ServiceControl: Send + Sync {
    /// Start a unit and wait for the job to finish.
    async fn start_unit(&self, name: &UnitName) -> Result<UnitActionOutcome, SystemdError>;
    /// Stop a unit and wait for the job to finish.
    async fn stop_unit(&self, name: &UnitName) -> Result<UnitActionOutcome, SystemdError>;
}

/// Inbound (driving) port: the systemd operations gilfoyle exposes.
///
/// Names are taken as raw strings and normalised here, and mutations are checked
/// against the allowlist before reaching the adapter.
#[async_trait]
pub trait SystemdAdmin: Send + Sync {
    /// List units matching a filter.
    async fn list_units(&self, filter: &UnitFilter) -> Result<Vec<Unit>, AppError>;
    /// Read the detailed status of one unit.
    async fn unit_status(&self, name: &str) -> Result<UnitStatus, AppError>;
    /// Start a managed unit.
    async fn start_unit(&self, name: &str) -> Result<UnitActionOutcome, AppError>;
    /// Stop a managed unit.
    async fn stop_unit(&self, name: &str) -> Result<UnitActionOutcome, AppError>;
}

/// Outbound (driven) port: read and mutate packages through PackageKit.
///
/// Implemented by the PackageKit adapter in `gilfoyle-packagekit`. Reads are
/// open; the adapter never installs or removes a package.
#[async_trait]
pub trait PackageManager: Send + Sync {
    /// List installed packages.
    async fn list_installed(&self, filter: &PackageFilter) -> Result<PackageList, PackageError>;
    /// List available updates.
    async fn check_updates(&self, filter: &UpdateFilter) -> Result<UpdateList, PackageError>;
    /// Simulate applying the given updates and report what it would do.
    async fn plan(&self, package_ids: &[String]) -> Result<UpgradePlan, PackageError>;
    /// Apply the given updates.
    async fn apply(&self, package_ids: &[String]) -> Result<UpgradeReport, PackageError>;
    /// Refresh the package metadata cache.
    async fn refresh(&self, force: bool) -> Result<RefreshReport, PackageError>;
}

/// Inbound (driving) port: the package operations gilfoyle exposes.
///
/// Reads are open; the mutations are checked against the allowlist, and an
/// upgrade is refused when its plan crosses the install/remove boundary.
#[async_trait]
pub trait PackageAdmin: Send + Sync {
    /// List installed packages.
    async fn list_packages(&self, filter: &PackageFilter) -> Result<PackageList, AppError>;
    /// List available updates.
    async fn list_updates(&self, filter: &UpdateFilter) -> Result<UpdateList, AppError>;
    /// Simulate an upgrade and report what it would do, optionally restricted to
    /// one package by exact name.
    async fn preview_upgrade(&self, package: Option<&str>) -> Result<UpgradePlan, AppError>;
    /// Refresh the package metadata cache.
    async fn refresh_packages(&self, force: bool) -> Result<RefreshReport, AppError>;
    /// Apply available upgrades, optionally restricted to one package by exact
    /// name.
    async fn upgrade_packages(&self, package: Option<&str>) -> Result<UpgradeReport, AppError>;
}

/// Outbound (driven) port: read-only access to Docker containers.
///
/// Implemented by the Docker adapter in `gilfoyle-docker`.
#[async_trait]
pub trait ContainerCatalog: Send + Sync {
    /// List containers matching a filter.
    async fn list_containers(
        &self,
        filter: &ContainerFilter,
    ) -> Result<Vec<Container>, DockerError>;
    /// Read the detailed status of one container.
    async fn container_status(
        &self,
        reference: &ContainerRef,
    ) -> Result<ContainerStatus, DockerError>;
    /// Resolve a reference to the container's id, names and current state.
    async fn resolve(&self, reference: &ContainerRef) -> Result<ContainerIdentity, DockerError>;
}

/// Outbound (driven) port: start, stop and restart Docker containers.
///
/// Implemented by the Docker adapter in `gilfoyle-docker`. There is no create
/// or remove: the action vocabulary is closed in the core.
#[async_trait]
pub trait ContainerControl: Send + Sync {
    /// Start the container with the given id.
    async fn start_container(&self, id: &str) -> Result<(), DockerError>;
    /// Stop the container with the given id.
    async fn stop_container(&self, id: &str) -> Result<(), DockerError>;
    /// Restart the container with the given id.
    async fn restart_container(&self, id: &str) -> Result<(), DockerError>;
}

/// Inbound (driving) port: the Docker operations gilfoyle exposes.
///
/// References are taken as raw strings and normalised here, and mutations are
/// checked against the allowlist before reaching the adapter.
#[async_trait]
pub trait DockerAdmin: Send + Sync {
    /// List containers matching a filter.
    async fn list_containers(&self, filter: &ContainerFilter) -> Result<Vec<Container>, AppError>;
    /// Read the detailed status of one container.
    async fn container_status(&self, reference: &str) -> Result<ContainerStatus, AppError>;
    /// Start a managed container.
    async fn start_container(&self, reference: &str) -> Result<ContainerActionOutcome, AppError>;
    /// Stop a managed container.
    async fn stop_container(&self, reference: &str) -> Result<ContainerActionOutcome, AppError>;
    /// Restart a managed container.
    async fn restart_container(&self, reference: &str) -> Result<ContainerActionOutcome, AppError>;
}
