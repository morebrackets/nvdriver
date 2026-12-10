//! Offline per-device composition candidates; no hardware activation or dispatch.
use super::capability_contract::{Capability, ComponentId, Contract, Requirement};
use super::{chip_arch::BootId, gv100::load::access::PciAddress};
use core::num::NonZeroU64;

/// Firmware identity and interface evidence must be explicit; "unknown" never
/// matches a verified no-firmware path. Hashes are supplied by the evidence owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Firmware {
    VerifiedNoFirmware,
    Verified {
        image_digest: [u8; 32],
        abi_digest: [u8; 32],
    },
}

/// Evidence scope includes a generation to prevent stale reuse after rebind.
/// Topology and limits digests represent externally verified board facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceScope {
    pub pci: PciAddress,
    pub generation: NonZeroU64,
    pub chip: BootId,
    pub product: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub firmware: Firmware,
    pub topology_digest: [u8; 32],
    pub board_limits_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Candidate<'a> {
    pub scope: DeviceScope,
    pub contract: Contract<'a>,
    pub capability: Capability,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Policy {
    CompatibilityOnly,
    PhysicallyQualified,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ForeignScope,
    Duplicate(ComponentId),
    Missing(ComponentId),
    VersionMismatch(ComponentId),
    Unavailable(ComponentId),
    Unqualified(ComponentId),
    DependencyOrder {
        consumer: ComponentId,
        provider: ComponentId,
    },
}

/// A validated, immutable view of exactly one device's component metadata.
/// Does not establish that the caller's evidence is authentic or current.
pub struct Manifest<'a> {
    scope: DeviceScope,
    entries: &'a [Candidate<'a>],
}

impl<'a> Manifest<'a> {
    pub fn new(scope: DeviceScope, entries: &'a [Candidate<'a>]) -> Result<Self, Error> {
        for (i, entry) in entries.iter().enumerate() {
            if entry.scope != scope {
                return Err(Error::ForeignScope);
            }
            if entries[..i]
                .iter()
                .any(|p| p.contract.component == entry.contract.component)
            {
                return Err(Error::Duplicate(entry.contract.component));
            }
        }
        Ok(Self { scope, entries })
    }

    fn find(&self, required: Requirement, policy: Policy) -> Result<&Candidate<'a>, Error> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.contract.component == required.component)
            .ok_or(Error::Missing(required.component))?;
        if !entry.contract.matches(required) {
            return Err(Error::VersionMismatch(required.component));
        }
        if !entry.capability.compatible() {
            return Err(Error::Unavailable(required.component));
        }
        if policy == Policy::PhysicallyQualified && !entry.capability.physically_qualified() {
            return Err(Error::Unqualified(required.component));
        }
        Ok(entry)
    }

    /// Validate a proposed provider-before-consumer order for a set of roots.
    /// The existing lifecycle planner supplies the order. All selected components,
    /// including transitive requirements, must be present and compatible. This
    /// preflight is read-only and is not an activation or teardown authority.
    pub fn validate_plan(
        &self,
        scope: DeviceScope,
        roots: &[Requirement],
        order: &[Requirement],
        policy: Policy,
    ) -> Result<(), Error> {
        if scope != self.scope {
            return Err(Error::ForeignScope);
        }
        for (index, requirement) in order.iter().enumerate() {
            if order[..index]
                .iter()
                .any(|r| r.component == requirement.component)
            {
                return Err(Error::Duplicate(requirement.component));
            }
            let entry = self.find(*requirement, policy)?;
            for dep in entry.contract.requires {
                self.find(*dep, policy)?;
                if !order[..index].contains(dep) {
                    return Err(Error::DependencyOrder {
                        consumer: requirement.component,
                        provider: dep.component,
                    });
                }
            }
        }
        for root in roots {
            self.find(*root, policy)?;
            if !order.contains(root) {
                return Err(Error::Missing(root.component));
            }
        }
        Ok(())
    }

    /// Resolve a single required component and its immediate dependencies.
    /// This is candidate selection only. Transitive/cyclic dependency validation
    /// and lifecycle ordering are separate gates before any activation.
    pub fn resolve(
        &self,
        scope: DeviceScope,
        required: Requirement,
        policy: Policy,
    ) -> Result<&Candidate<'a>, Error> {
        if scope != self.scope {
            return Err(Error::ForeignScope);
        }
        let entry = self.find(required, policy)?;
        for dep in entry.contract.requires {
            self.find(*dep, policy)?;
        }
        Ok(entry)
    }
}

/// A reviewed implementation supplied by an existing subsystem, not a
/// generated function pointer or an inferred hardware protocol.
pub struct Implementation<'a, T> {
    pub scope: DeviceScope,
    pub requirement: Requirement,
    pub provider: &'a T,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindError {
    Plan(Error),
    ForeignScope,
    Missing(ComponentId),
    Duplicate(ComponentId),
    Unexpected(ComponentId),
    VersionMismatch(ComponentId),
}

/// Immutable, device-scoped association between an ordered contract plan and
/// concrete typed providers. Construct only after all transitive requirements
/// have passed the existing manifest preflight. Does not initialize hardware.
pub struct BoundPlan<'a, T> {
    scope: DeviceScope,
    order: &'a [Requirement],
    providers: &'a [Implementation<'a, T>],
}

impl<'a, T> BoundPlan<'a, T> {
    pub fn new(
        manifest: &Manifest<'_>,
        scope: DeviceScope,
        roots: &[Requirement],
        order: &'a [Requirement],
        policy: Policy,
        providers: &'a [Implementation<'a, T>],
    ) -> Result<Self, BindError> {
        manifest
            .validate_plan(scope, roots, order, policy)
            .map_err(BindError::Plan)?;
        for (i, binding) in providers.iter().enumerate() {
            if binding.scope != scope {
                return Err(BindError::ForeignScope);
            }
            let component = binding.requirement.component;
            if providers[..i]
                .iter()
                .any(|p| p.requirement.component == component)
            {
                return Err(BindError::Duplicate(component));
            }
            let expected = order
                .iter()
                .find(|r| r.component == component)
                .ok_or(BindError::Unexpected(component))?;
            if *expected != binding.requirement {
                return Err(BindError::VersionMismatch(component));
            }
        }
        for r in order {
            if !providers.iter().any(|p| p.requirement == *r) {
                return Err(BindError::Missing(r.component));
            }
        }
        Ok(Self {
            scope,
            order,
            providers,
        })
    }

    /// Scope must still match at selection time; callers own device lifetime
    /// and locking. This method does not certify caller-supplied evidence.
    pub fn provider(
        &self,
        scope: DeviceScope,
        requirement: Requirement,
    ) -> Result<&'a T, BindError> {
        if scope != self.scope {
            return Err(BindError::ForeignScope);
        }
        let binding = self
            .providers
            .iter()
            .find(|p| p.requirement.component == requirement.component)
            .ok_or(BindError::Unexpected(requirement.component))?;
        if binding.requirement != requirement {
            return Err(BindError::VersionMismatch(requirement.component));
        }
        Ok(binding.provider)
    }

    pub fn order(&self, scope: DeviceScope) -> Result<&'a [Requirement], BindError> {
        if scope != self.scope {
            return Err(BindError::ForeignScope);
        }
        Ok(self.order)
    }
}

#[cfg(test)]
mod tests {
    use super::super::capability_contract::{
        Activation, ComponentKind, InterfaceVersion, Qualification,
    };
    use super::*;

    const VERSION: InterfaceVersion = InterfaceVersion { major: 1, minor: 0 };
    const MEM: ComponentId = ComponentId {
        kind: ComponentKind::Memory,
        instance: 0,
    };
    const NEW: ComponentId = ComponentId {
        kind: ComponentKind::Extension {
            namespace: 1,
            kind: 42,
        },
        instance: 0,
    };
    const DEP: [Requirement; 1] = [Requirement {
        component: MEM,
        version: VERSION,
    }];

    fn scope(slot: u8) -> DeviceScope {
        DeviceScope {
            pci: PciAddress {
                domain: 0,
                bus: 1,
                slot,
                function: 0,
            },
            generation: NonZeroU64::new(1).unwrap(),
            chip: BootId::decode(0, 0x1720_0000),
            product: 1,
            subsystem_vendor: 2,
            subsystem_device: 3,
            firmware: Firmware::Verified {
                image_digest: [1; 32],
                abi_digest: [2; 32],
            },
            topology_digest: [3; 32],
            board_limits_digest: [4; 32],
        }
    }
    fn entry<'a>(
        scope: DeviceScope,
        id: ComponentId,
        deps: &'a [Requirement],
        qualification: Qualification,
    ) -> Candidate<'a> {
        Candidate {
            scope,
            contract: Contract {
                component: id,
                version: VERSION,
                requires: deps,
            },
            capability: Capability::Compatible {
                activation: Activation::Disabled,
                qualification,
            },
        }
    }
    fn req(id: ComponentId) -> Requirement {
        Requirement {
            component: id,
            version: VERSION,
        }
    }

    #[test]
    fn synthetic_component_reuses_memory_contract() {
        let s = scope(1);
        let entries = [
            entry(s, NEW, &DEP, Qualification::Offline),
            entry(s, MEM, &[], Qualification::Offline),
        ];
        let m = Manifest::new(s, &entries).unwrap();
        assert_eq!(
            m.resolve(s, req(NEW), Policy::CompatibilityOnly),
            Ok(&entries[0])
        );
        assert_eq!(
            m.resolve(s, req(NEW), Policy::PhysicallyQualified),
            Err(Error::Unqualified(NEW))
        );
        let reversed = [entries[1], entries[0]];
        assert_eq!(
            Manifest::new(s, &reversed)
                .unwrap()
                .resolve(s, req(NEW), Policy::CompatibilityOnly),
            Ok(&entries[0])
        );
    }

    #[test]
    fn exact_identity_rejects_foreign_and_stale_contexts() {
        let s = scope(1);
        let entries = [entry(s, MEM, &[], Qualification::Physical)];
        let m = Manifest::new(s, &entries).unwrap();
        for wrong in [
            scope(2),
            DeviceScope {
                generation: NonZeroU64::new(2).unwrap(),
                ..s
            },
            DeviceScope {
                chip: BootId::decode(0, 0x1920_0000),
                ..s
            },
            DeviceScope {
                firmware: Firmware::VerifiedNoFirmware,
                ..s
            },
            DeviceScope {
                firmware: Firmware::Verified {
                    image_digest: [1; 32],
                    abi_digest: [9; 32],
                },
                ..s
            },
            DeviceScope {
                topology_digest: [9; 32],
                ..s
            },
            DeviceScope {
                board_limits_digest: [9; 32],
                ..s
            },
            DeviceScope {
                subsystem_device: 4,
                ..s
            },
        ] {
            assert_eq!(
                m.resolve(wrong, req(MEM), Policy::CompatibilityOnly),
                Err(Error::ForeignScope)
            );
            assert!(matches!(
                Manifest::new(wrong, &entries),
                Err(Error::ForeignScope)
            ));
        }
    }

    #[test]
    fn mixed_devices_remain_isolated() {
        let a = scope(1);
        let b = DeviceScope {
            chip: BootId::decode(0, 0x1920_0000),
            ..scope(2)
        };
        let ae = [entry(a, MEM, &[], Qualification::Physical)];
        let be = [entry(b, MEM, &[], Qualification::Offline)];
        let am = Manifest::new(a, &ae).unwrap();
        let bm = Manifest::new(b, &be).unwrap();
        assert!(am.resolve(a, req(MEM), Policy::PhysicallyQualified).is_ok());
        assert_eq!(
            bm.resolve(b, req(MEM), Policy::PhysicallyQualified),
            Err(Error::Unqualified(MEM))
        );
        assert_eq!(
            am.resolve(b, req(MEM), Policy::CompatibilityOnly),
            Err(Error::ForeignScope)
        );
    }

    #[test]
    fn missing_wrong_version_absent_and_duplicate_fail_closed() {
        let s = scope(1);
        let new = entry(s, NEW, &DEP, Qualification::Physical);
        let mem = entry(s, MEM, &[], Qualification::Physical);
        let only = [new];
        assert_eq!(
            Manifest::new(s, &only)
                .unwrap()
                .resolve(s, req(NEW), Policy::CompatibilityOnly),
            Err(Error::Missing(MEM))
        );
        let wrong = [
            new,
            Candidate {
                contract: Contract {
                    version: InterfaceVersion { major: 2, minor: 0 },
                    ..mem.contract
                },
                ..mem
            },
        ];
        assert_eq!(
            Manifest::new(s, &wrong)
                .unwrap()
                .resolve(s, req(NEW), Policy::CompatibilityOnly),
            Err(Error::VersionMismatch(MEM))
        );
        for capability in [
            Capability::Unknown,
            Capability::Absent,
            Capability::Discovered,
            Capability::Implemented,
        ] {
            let absent = [new, Candidate { capability, ..mem }];
            assert_eq!(
                Manifest::new(s, &absent)
                    .unwrap()
                    .resolve(s, req(NEW), Policy::CompatibilityOnly),
                Err(Error::Unavailable(MEM))
            );
        }
        assert!(matches!(
            Manifest::new(s, &[mem, mem]),
            Err(Error::Duplicate(MEM))
        ));
    }

    #[test]
    fn physical_policy_applies_to_immediate_dependencies() {
        let s = scope(1);
        let entries = [
            entry(s, NEW, &DEP, Qualification::Physical),
            entry(s, MEM, &[], Qualification::Offline),
        ];
        assert_eq!(
            Manifest::new(s, &entries)
                .unwrap()
                .resolve(s, req(NEW), Policy::PhysicallyQualified),
            Err(Error::Unqualified(MEM))
        );
    }
    #[test]
    fn lifecycle_plan_checks_transitive_dependencies_and_cycles() {
        const FW: ComponentId = ComponentId {
            kind: ComponentKind::Firmware,
            instance: 0,
        };
        let s = scope(1);
        let fw_dep = [req(FW)];
        let entries = [
            entry(s, NEW, &DEP, Qualification::Offline),
            entry(s, MEM, &fw_dep, Qualification::Offline),
            entry(s, FW, &[], Qualification::Offline),
        ];
        let m = Manifest::new(s, &entries).unwrap();
        let order = [req(FW), req(MEM), req(NEW)];
        assert_eq!(
            m.validate_plan(s, &[req(NEW)], &order, Policy::CompatibilityOnly),
            Ok(())
        );
        assert_eq!(
            m.validate_plan(s, &[req(NEW)], &order[1..], Policy::CompatibilityOnly),
            Err(Error::DependencyOrder {
                consumer: MEM,
                provider: FW
            })
        );
        assert_eq!(
            m.validate_plan(
                s,
                &[req(NEW)],
                &[req(FW), req(MEM)],
                Policy::CompatibilityOnly
            ),
            Err(Error::Missing(NEW))
        );
        assert_eq!(
            m.validate_plan(
                s,
                &[req(NEW)],
                &[req(FW), req(MEM), req(NEW), req(NEW)],
                Policy::CompatibilityOnly
            ),
            Err(Error::Duplicate(NEW))
        );
        let cycle = [req(NEW)];
        let cyclic = [
            entries[0],
            entries[1],
            entry(s, FW, &cycle, Qualification::Offline),
        ];
        let m = Manifest::new(s, &cyclic).unwrap();
        assert_eq!(
            m.validate_plan(s, &[req(NEW)], &order, Policy::CompatibilityOnly),
            Err(Error::DependencyOrder {
                consumer: FW,
                provider: NEW
            })
        );
    }

    #[test]
    fn existing_engine_planner_orders_synthetic_components() {
        use super::super::engine_set::{Construction, EngineSet, List, Order};
        // Synthetic class IDs, solely for this host-side test.
        let order = [
            Order {
                class_id: 1,
                flags: 15,
            },
            Order {
                class_id: 2,
                flags: 15,
            },
        ];
        let engines = EngineSet::build(&order, |_| 1, |_| Construction::Constructed).unwrap();
        let s = scope(1);
        let entries = [
            entry(s, NEW, &DEP, Qualification::Offline),
            entry(s, MEM, &[], Qualification::Offline),
        ];
        let m = Manifest::new(s, &entries).unwrap();
        for list in List::ALL {
            let ids = engines.list(list);
            assert_eq!(ids.len(), 2);
            let translate = |descriptor| match descriptor {
                256 => req(MEM),
                512 => req(NEW),
                _ => panic!("unknown synthetic descriptor"),
            };
            let mut mapped = [translate(ids[0]), translate(ids[1])];
            if matches!(list, List::Unload | List::Destroy) {
                mapped.reverse();
            }
            assert_eq!(
                m.validate_plan(s, &[req(NEW)], &mapped, Policy::CompatibilityOnly),
                Ok(())
            );
        }
        let invalid =
            EngineSet::build(&[order[1], order[0]], |_| 1, |_| Construction::Constructed).unwrap();
        assert_eq!(invalid.list(List::Init), &[512, 256]);
        assert_eq!(
            m.validate_plan(
                s,
                &[req(NEW)],
                &[req(NEW), req(MEM)],
                Policy::CompatibilityOnly
            ),
            Err(Error::DependencyOrder {
                consumer: NEW,
                provider: MEM
            })
        );
    }

    #[test]
    fn bound_plan_resolves_typed_implementations_and_preserves_scope() {
        let s = scope(1);
        let entries = [
            entry(s, MEM, &[], Qualification::Offline),
            entry(s, NEW, &DEP, Qualification::Offline),
        ];
        let m = Manifest::new(s, &entries).unwrap();
        let order = [req(MEM), req(NEW)];
        let roots = [req(NEW)];
        let baseline: fn(u32) -> u32 = |v| v + 1;
        let extension: fn(u32) -> u32 = |v| v * 2;
        let providers = [
            Implementation {
                scope: s,
                requirement: req(NEW),
                provider: &extension,
            },
            Implementation {
                scope: s,
                requirement: req(MEM),
                provider: &baseline,
            },
        ];
        let b =
            BoundPlan::new(&m, s, &roots, &order, Policy::CompatibilityOnly, &providers).unwrap();
        let result = b
            .order(s)
            .unwrap()
            .iter()
            .fold(3, |value, r| b.provider(s, *r).unwrap()(value));
        assert_eq!(result, 8);
        assert_eq!(b.provider(scope(2), req(NEW)), Err(BindError::ForeignScope));
        assert_eq!(b.order(scope(2)), Err(BindError::ForeignScope));
        assert!(matches!(
            BoundPlan::new(
                &m,
                s,
                &roots,
                &order,
                Policy::PhysicallyQualified,
                &providers
            ),
            Err(BindError::Plan(Error::Unqualified(MEM)))
        ));
    }

    #[test]
    fn bound_plan_rejects_missing_duplicate_stale_and_wrong_version_providers() {
        let s = scope(1);
        let entries = [
            entry(s, MEM, &[], Qualification::Offline),
            entry(s, NEW, &DEP, Qualification::Offline),
        ];
        let m = Manifest::new(s, &entries).unwrap();
        let order = [req(MEM), req(NEW)];
        let roots = [req(NEW)];
        let good = Implementation {
            scope: s,
            requirement: req(MEM),
            provider: &7,
        };
        let new = Implementation {
            scope: s,
            requirement: req(NEW),
            provider: &8,
        };
        assert!(matches!(
            BoundPlan::new(&m, s, &roots, &order, Policy::CompatibilityOnly, &[good]),
            Err(BindError::Missing(NEW))
        ));
        let good = Implementation {
            scope: s,
            requirement: req(MEM),
            provider: &7,
        };
        let stale = Implementation {
            scope: scope(2),
            ..new
        };
        assert!(matches!(
            BoundPlan::new(
                &m,
                s,
                &roots,
                &order,
                Policy::CompatibilityOnly,
                &[good, stale]
            ),
            Err(BindError::ForeignScope)
        ));
        let good = Implementation {
            scope: s,
            requirement: req(MEM),
            provider: &7,
        };
        let wrong = Implementation {
            requirement: Requirement {
                version: InterfaceVersion { major: 2, minor: 0 },
                ..req(NEW)
            },
            ..new
        };
        assert!(matches!(
            BoundPlan::new(
                &m,
                s,
                &roots,
                &order,
                Policy::CompatibilityOnly,
                &[good, wrong]
            ),
            Err(BindError::VersionMismatch(NEW))
        ));
        let dup = [
            Implementation {
                scope: s,
                requirement: req(MEM),
                provider: &7,
            },
            Implementation {
                scope: s,
                requirement: req(MEM),
                provider: &9,
            },
        ];
        assert!(matches!(
            BoundPlan::new(&m, s, &roots, &order, Policy::CompatibilityOnly, &dup),
            Err(BindError::Duplicate(MEM))
        ));
    }
}
