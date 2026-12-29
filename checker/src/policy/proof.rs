//! Meaning of service sets and allocation limits, for the proofs only

use vstd::prelude::*;

use super::{AllocationLimits, AllocationPolicy, Bound, Service, ServiceSet};

verus! {

/// Bit of a service, written down independently of [`Service::bit`]
pub open spec fn bit(service: Service) -> u8 {
    match service {
        Service::Fs => 1,
        Service::Net => 2,
        Service::Stdio => 4,
        Service::Clock => 8,
        Service::Env => 16,
        Service::Process => 32,
    }
}

/// Whether a set has a service
pub open(super) spec fn lists(set: ServiceSet, service: Service) -> bool {
    set.0 & bit(service) != 0
}

/// Grows whenever a set gains a service, which bounds how often that can happen
pub open(super) spec fn rank(set: ServiceSet) -> nat {
    set.0 as nat
}

pub(super) proof fn lemma_rank(a: u8, b: u8)
    ensures
        a <= a | b,
{
    assert(a <= a | b) by (bit_vector);
}

/// Request limit of a budget
pub open(super) spec fn allocations(limits: AllocationLimits) -> Option<u64> {
    match limits.0 {
        Bound::Allocations(allocations) | Bound::Both { allocations, .. } => Some(allocations),
        Bound::Bytes(_) => None,
    }
}

/// Byte limit of a budget
pub open(super) spec fn bytes(limits: AllocationLimits) -> Option<u64> {
    match limits.0 {
        Bound::Bytes(bytes) | Bound::Both { bytes, .. } => Some(bytes),
        Bound::Allocations(_) => None,
    }
}

/// Positive request limit without a guard, which only a count on every path can establish
pub open spec fn judged_requests(policy: AllocationPolicy) -> Option<u64> {
    match policy {
        AllocationPolicy::Requests(limit) if limit > 0 => Some(limit),
        _ => None,
    }
}

/// Whether a policy fails without complete allocation facts
pub open spec fn needs_facts(policy: AllocationPolicy) -> bool {
    is_zero(policy) || judged_requests(policy) is Some
}

/// Whether a policy has a limit of zero, in either dimension
pub open spec fn is_zero(policy: AllocationPolicy) -> bool {
    match policy {
        AllocationPolicy::Unlimited => false,
        AllocationPolicy::None | AllocationPolicy::GuardedNone => true,
        AllocationPolicy::Requests(limit) => limit == 0,
        AllocationPolicy::Guarded(limits) => {
            allocations(limits) == Some(0u64) || bytes(limits) == Some(0u64)
        },
    }
}

pub(super) proof fn lemma_insert(set: u8, service: Service, other: Service)
    ensures
        (set | bit(service)) & bit(other) != 0 <==> (set & bit(other) != 0 || service == other),
{
    let (a, b) = (bit(service), bit(other));
    assert(a == 1 || a == 2 || a == 4 || a == 8 || a == 16 || a == 32);
    assert(b == 1 || b == 2 || b == 4 || b == 8 || b == 16 || b == 32);
    assert((set | a) & b != 0 <==> (set & b != 0 || a & b != 0)) by (bit_vector);
    assert(a == b ==> a & b != 0) by (bit_vector)
        requires b == 1 || b == 2 || b == 4 || b == 8 || b == 16 || b == 32;
    assert(a != b ==> a & b == 0) by (bit_vector)
        requires
            a == 1 || a == 2 || a == 4 || a == 8 || a == 16 || a == 32,
            b == 1 || b == 2 || b == 4 || b == 8 || b == 16 || b == 32;
}

pub(super) broadcast proof fn lemma_empty(set: ServiceSet, service: Service)
    requires
        set.0 == 0,
    ensures
        !#[trigger] lists(set, service),
{
    let b = bit(service);
    assert(0u8 & b == 0) by (bit_vector);
}

/// Union and difference work bit by bit
pub(super) proof fn lemma_combine(a: u8, b: u8, service: Service)
    ensures
        (a | b) & bit(service) != 0 <==> (a & bit(service) != 0 || b & bit(service) != 0),
        (a & !b) & bit(service) != 0 <==> (a & bit(service) != 0 && b & bit(service) == 0),
{
    let c = bit(service);
    assert((a | b) & c != 0 <==> (a & c != 0 || b & c != 0)) by (bit_vector);
    assert((a & !b) & c != 0 <==> (a & c != 0 && b & c == 0)) by (bit_vector)
        requires c == 1 || c == 2 || c == 4 || c == 8 || c == 16 || c == 32;
}

pub(super) proof fn lemma_shifts()
    ensures
        1u8 << 0u8 == 1,
        1u8 << 1u8 == 2,
        1u8 << 2u8 == 4,
        1u8 << 3u8 == 8,
        1u8 << 4u8 == 16,
        1u8 << 5u8 == 32,
{
    assert(1u8 << 0u8 == 1 && 1u8 << 1u8 == 2 && 1u8 << 2u8 == 4 && 1u8 << 3u8 == 8 && 1u8 << 4u8
        == 16 && 1u8 << 5u8 == 32) by (bit_vector);
}

/// Position of a service in [`Service::ALL`]
pub open spec fn position(service: Service) -> int {
    match service {
        Service::Fs => 0,
        Service::Net => 1,
        Service::Stdio => 2,
        Service::Clock => 3,
        Service::Env => 4,
        Service::Process => 5,
    }
}

/// The list of all services misses none
pub proof fn lemma_all_services()
    ensures
        Service::ALL@.len() == 6,
        forall|service: Service| Service::ALL@[#[trigger] position(service)] == service,
{
}

pub proof fn lemma_position(i: int)
    requires
        0 <= i < 6,
    ensures
        position(Service::ALL@[i]) == i,
        forall|service: Service| position(service) == i ==> service == Service::ALL@[i],
{
}

} // verus!
