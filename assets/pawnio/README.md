Module blobs from namazso/PawnIO.Modules release 0.2.12 (https://github.com/namazso/PawnIO.Modules),
LGPL-2.1-or-later (see COPYING). AMDFamily17.bin, RyzenSMU.bin, IntelMSR.bin and IntelMCHBAR.bin are embedded in PC Info
unmodified. Only read functions are called: ioctl_read_smn and ioctl_read_msr (AMDFamily17), ioctl_get_code_name,
ioctl_resolve_pm_table, ioctl_update_pm_table and ioctl_read_pm_table (RyzenSMU: the SMU's power-management
table), and ioctl_read_msr (IntelMSR: thermal, RAPL energy and performance-status MSRs; its ioctl_write_msr is
never called), and from IntelMCHBAR.bin ioctl_read_dword and ioctl_read_qword (the Intel memory controller's
registers, for the memory timings; the module has no write function). SmbusPIIX4.bin is embedded since 0.1.15: only ioctl_piix4_port_sel with -1 (read the port, never switch it) and ioctl_smbus_xfer with read byte / read word transactions are called, to read the DDR5 SPD hubs' device type and temperature registers. LpcIO.bin is embedded since 0.1.15 to find the Nuvoton Super I/O chip: ioctl_select_slot, ioctl_find_bars, ioctl_superio_inb, ioctl_superio_outb (logical-device select, and clearing the BIOS's port lock CR28 bit 4), ioctl_pio_outb (config-mode key/exit, hardware-monitor index and bank select) and ioctl_pio_inb.
