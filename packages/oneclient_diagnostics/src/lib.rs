//! Native automated performance diagnostic suite for OneClient / OneLauncher.

pub mod env_audit;

pub use env_audit::{
    AuditConfig, AuditWarning, BackgroundProcessAlert, CpuInfo, EnvironmentAudit, GpuInfo, GpuKind,
    GpuTopology, GpuVendor, HardwareProfile, MemoryInfo, ProcessAlertReason, ProcessThresholds,
    RamAllocationAdvice, RamAllocationStatus, RamBudgetBreakdown, WarningSeverity,
    evaluate_ram_allocation, run_environment_audit, run_environment_audit_with,
};
