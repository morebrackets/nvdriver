DefinitionBlock ("", "SSDT", 2, "NVRST", "PSRTEST", 1)
{
    Scope (\_SB) {
        Device (NVPA) {
            Name (_HID, "NVRS0753")
            Name (PSRC, One)
            Name (LATE, Zero)
            Name (DEAD, Zero)

            Method (_PSR, 0, Serialized) {
                If (LATE == One) {
                    // Report stale AC once. The settled state generates no new event.
                    LATE = Zero
                    PSRC = Zero
                    Return (One)
                }
                If (LATE == 2) {
                    // Settle after 125 ms of guest time from the first read.
                    If (DEAD == Zero) {
                        DEAD = Timer () + 1250000
                    }
                    If (Timer () >= DEAD) {
                        LATE = Zero
                        PSRC = Zero
                    }
                }
                Return (PSRC)
            }

            Method (UNPL, 0, Serialized) {
                LATE = One
                Notify (NVPA, 0x80)
            }

            Method (SRCE, 0, Serialized) {
                Return (PSRC)
            }

            Method (PLUG, 0, Serialized) {
                PSRC = One
                Notify (NVPA, 0x00)
            }

            Method (HOLD, 0, Serialized) {
                LATE = 2
                DEAD = Zero
                Notify (NVPA, 0x80)
            }
        }
    }
}
