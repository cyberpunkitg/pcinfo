Module blobs from namazso/PawnIO.Modules release 0.2.12 (https://github.com/namazso/PawnIO.Modules),
LGPL-2.1-or-later (see COPYING). AMDFamily17.bin and RyzenSMU.bin are embedded in PC Info unmodified. Only read
functions are called: ioctl_read_smn and ioctl_read_msr (AMDFamily17), and ioctl_get_code_name,
ioctl_resolve_pm_table, ioctl_update_pm_table and ioctl_read_pm_table (RyzenSMU: the SMU's power-management
table). SmbusPIIX4.bin is kept for later (EXPO profiles from the SPD hub) and is not embedded.
