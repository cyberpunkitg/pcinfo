Module blobs from namazso/PawnIO.Modules release 0.2.12 (https://github.com/namazso/PawnIO.Modules),
LGPL-2.1-or-later (see COPYING). AMDFamily17.bin, RyzenSMU.bin and IntelMSR.bin are embedded in PC Info
unmodified. Only read functions are called: ioctl_read_smn and ioctl_read_msr (AMDFamily17), ioctl_get_code_name,
ioctl_resolve_pm_table, ioctl_update_pm_table and ioctl_read_pm_table (RyzenSMU: the SMU's power-management
table), and ioctl_read_msr (IntelMSR: thermal, RAPL energy and performance-status MSRs; its ioctl_write_msr is
never called). SmbusPIIX4.bin is kept for later (EXPO profiles from the SPD hub) and is not embedded.
