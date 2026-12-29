//! The slots and the list that they are in, with a proof for any number of them that copies,
//! moves, deletions and `revoke` do what they are to. `make kernel-verus` checks it.
//!
//! What it takes as given: that calls are made one at a time, as the kernel has one lock, and that
//! `emptied` keeps to what `Emptied` says. Nothing outside of this file can write to a slot.
#![allow(
    dead_code,
    clippy::collapsible_if,
    clippy::assign_op_pattern,
    clippy::declare_interior_mutable_const,
    reason = "some is for the proof only, and Verus does not take all that Rust does"
)]

use vstd::cell::CellId;
use vstd::cell::pcell::{PCell, PointsTo};
use vstd::prelude::*;

verus! {

broadcast use vstd::seq::group_seq_axioms;

pub struct Node<'a, C> {
    pub capability: Option<C>,
    pub depth: u32,
    pub previous: Option<&'a Slot<'a, C>>,
    pub next: Option<&'a Slot<'a, C>>,
}

/// One cache line, so that to look one up is at most one miss.
#[repr(align(64))]
pub struct Slot<'a, C> {
    node: PCell<Node<'a, C>>,
}

/// What the proofs know of one slot that is in use.
pub ghost struct Entry<C> {
    pub id: CellId,
    pub capability: C,
    pub depth: int,
}

/// A copy changes nothing for the others. It descends from its source, and nothing from it.
pub proof fn copies_one<C>(v: Seq<Entry<C>>, i: int, new: Entry<C>)
    requires valid(v), 0 <= i < v.len(), new.depth == v[i].depth + 1, !listed(v, new.id),
    ensures ({
        let w = v.insert(i + 1, new);
        &&& valid(w)
        &&& fewer(w, v)
        &&& descends(w, v[i].id, new.id)
        &&& forall|b: CellId| !descends(w, new.id, b)
    }),
{
    let w = v.insert(i + 1, new);
    assert(valid(w) && without(w, i + 1) == v) by { copy_undone(v, i, new); }
    assert(below(w, i, i + 1));
    assert forall|b: CellId| !descends(w, new.id, b) by {
        placed(w, i + 1);
        if descends(w, new.id, b) { nothing_below(v, i, new, place(w, b)); }
    }
    placed(w, i);
    placed(w, i + 1);
    deletes_one(w, i + 1);
}

proof fn nothing_below<C>(v: Seq<Entry<C>>, i: int, new: Entry<C>, j: int)
    requires no_gaps(v), 0 <= i < v.len(), new.depth == v[i].depth + 1,
    ensures !below(v.insert(i + 1, new), i + 1, j),
{
    let w = v.insert(i + 1, new);
    if below(w, i + 1, j) {
        assert(w[i + 2].depth > w[i + 1].depth);
        assert(w[i + 2] == v[i + 1]);
        assert(v[i + 1].depth <= v[i].depth + 1);
    }
}

#[verifier::spinoff_prover]
proof fn copy_undone<C>(v: Seq<Entry<C>>, i: int, new: Entry<C>)
    requires valid(v), 0 <= i < v.len(), new.depth == v[i].depth + 1, !listed(v, new.id),
    ensures valid(v.insert(i + 1, new)), without(v.insert(i + 1, new), i + 1) == v,
{
    let w = v.insert(i + 1, new);
    assert(distinct(w)) by {
        assert forall|k: int| 0 <= k < v.len() implies (#[trigger] v[k]).id != new.id by { assert(at(v, k, v[k].id)); }
    }
    assert(no_gaps(w)) by {
        assert forall|k: int, l: int| 0 <= k && l == k + 1 && l < w.len() implies (#[trigger] w[l]).depth <= (#[trigger] w[k]).depth + 1 by {
            if k < i { assert(v[l].depth <= v[k].depth + 1); }
            if k == i + 1 { assert(v[i + 1].depth <= v[i].depth + 1); }
            if k > i + 1 { assert(v[k].depth <= v[k - 1].depth + 1); }
        }
    }
    assert forall|j: int| !#[trigger] below(w, i + 1, j) by { nothing_below(v, i, new, j); }
    assert(without(w, i + 1) =~= v);
}

/// Who may read and write the slots. It is there for the proofs only.
pub tracked struct Forest<'a, C> {
    tracked nodes: Map<CellId, PointsTo<Node<'a, C>>>,
    /// Those in use: the lists, one after another.
    ghost order: Seq<CellId>,
}

/// What the proofs keep true of what is in the slots.
pub trait Authority: Copy {
    /// Of each by itself.
    spec fn good(self) -> bool;

    /// Of each and any that is behind it in the list, with whether that descends from it.
    spec fn fits(self, behind: Self, descends: bool) -> bool;
}

// ---- What a list of entries means

pub open spec fn distinct<C>(v: Seq<Entry<C>>) -> bool {
    forall|i: int, j: int| 0 <= i < v.len() && 0 <= j < v.len() && i != j ==> (#[trigger] v[i]).id != (#[trigger] v[j]).id
}

/// Each has its parent before it: no depth is left out.
pub open spec fn no_gaps<C>(v: Seq<Entry<C>>) -> bool {
    &&& v.len() > 0 ==> v[0].depth == 0
    &&& forall|i: int| 0 <= i < v.len() ==> (#[trigger] v[i]).depth >= 0
    &&& forall|i: int, j: int| 0 <= i && j == i + 1 && j < v.len() ==> (#[trigger] v[j]).depth <= (#[trigger] v[i]).depth + 1
}

pub open spec fn valid<C>(v: Seq<Entry<C>>) -> bool {
    distinct(v) && no_gaps(v)
}

pub open spec fn below<C>(v: Seq<Entry<C>>, i: int, j: int) -> bool {
    0 <= i < j < v.len() && forall|k: int| i < k <= j ==> (#[trigger] v[k]).depth > v[i].depth
}

/// It is opaque, as Verus would otherwise look at all pairs in each proof.
#[verifier::opaque]
pub open spec fn all_fit<C: Authority>(v: Seq<Entry<C>>) -> bool {
    &&& forall|i: int| 0 <= i < v.len() ==> (#[trigger] v[i]).capability.good()
    &&& forall|i: int, j: int| 0 <= i < j < v.len() ==> (#[trigger] v[i]).capability.fits((#[trigger] v[j]).capability, below(v, i, j))
}

/// What `all_fit` says of two.
pub proof fn two_fit<C: Authority>(v: Seq<Entry<C>>, i: int, j: int)
    requires all_fit(v), 0 <= i < j < v.len(),
    ensures v[i].capability.good(), v[j].capability.good(), v[i].capability.fits(v[j].capability, below(v, i, j)),
{
    reveal(all_fit);
}

pub proof fn one_fits<C: Authority>(v: Seq<Entry<C>>, i: int)
    requires all_fit(v), 0 <= i < v.len(),
    ensures v[i].capability.good(),
{
    reveal(all_fit);
}

pub open spec fn at<C>(v: Seq<Entry<C>>, i: int, id: CellId) -> bool {
    0 <= i < v.len() && v[i].id == id
}

pub open spec fn listed<C>(v: Seq<Entry<C>>, id: CellId) -> bool {
    exists|i: int| at(v, i, id)
}

pub open spec fn place<C>(v: Seq<Entry<C>>, id: CellId) -> int {
    choose|i: int| at(v, i, id)
}

/// `b` was copied from `a`, or from such a copy.
pub open spec fn descends<C>(v: Seq<Entry<C>>, a: CellId, b: CellId) -> bool {
    listed(v, a) && listed(v, b) && below(v, place(v, a), place(v, b))
}

pub proof fn same_depths<C>(v: Seq<Entry<C>>, w: Seq<Entry<C>>, i: int, j: int)
    requires v.len() == w.len(), forall|k: int| 0 <= k < v.len() ==> (#[trigger] v[k]).depth == (#[trigger] w[k]).depth,
    ensures below(v, i, j) <==> below(w, i, j),
{
    if below(v, i, j) {
        assert forall|k: int| i < k <= j implies (#[trigger] w[k]).depth > w[i].depth by { assert(v[k].depth > v[i].depth); }
    }
    if below(w, i, j) {
        assert forall|k: int| i < k <= j implies (#[trigger] v[k]).depth > v[i].depth by { assert(w[k].depth > w[i].depth); }
    }
}

/// Without the one at `i`, whose children become those of its parent.
pub open spec fn without<C>(v: Seq<Entry<C>>, i: int) -> Seq<Entry<C>> {
    Seq::new((v.len() - 1) as nat, |k: int| if k < i { v[k] } else {
        Entry { depth: v[k + 1].depth - if below(v, i, k + 1) { 1int } else { 0int }, ..v[k + 1] }
    })
}

/// Some have gone, and nothing has changed for the others: not what they have, nor who descends
/// from whom.
pub open spec fn fewer<C>(v: Seq<Entry<C>>, w: Seq<Entry<C>>) -> bool {
    &&& w.len() <= v.len()
    &&& forall|id: CellId| #[trigger] listed(w, id) ==> listed(v, id) && w[place(w, id)].capability == v[place(v, id)].capability
    &&& forall|a: CellId, b: CellId| listed(w, a) && listed(w, b) ==> (#[trigger] descends(w, a, b) <==> descends(v, a, b))
}

pub proof fn placed<C>(v: Seq<Entry<C>>, i: int)
    requires distinct(v), 0 <= i < v.len(),
    ensures listed(v, v[i].id), place(v, v[i].id) == i,
{
    assert(at(v, i, v[i].id));
}

pub proof fn fewer_twice<C>(u: Seq<Entry<C>>, v: Seq<Entry<C>>, w: Seq<Entry<C>>)
    requires fewer(u, v), fewer(v, w),
    ensures fewer(u, w),
{
    assert forall|a: CellId, b: CellId| listed(w, a) && listed(w, b) implies (#[trigger] descends(w, a, b) <==> descends(u, a, b)) by {
        assert(listed(v, a) && listed(v, b));
        assert(descends(w, a, b) <==> descends(v, a, b));
        assert(descends(v, a, b) <==> descends(u, a, b));
    }
}

/// A deletion leaves all others as they were.
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub proof fn deletes_one<C>(v: Seq<Entry<C>>, i: int)
    requires valid(v), 0 <= i < v.len(),
    ensures
        valid(without(v, i)),
        fewer(v, without(v, i)),
        !listed(without(v, i), v[i].id),
        forall|id: CellId| listed(v, id) && id != v[i].id ==> #[trigger] listed(without(v, i), id),
{
    let w = without(v, i);
    let up = |k: int| if k < i { k } else { k + 1 };
    assert forall|k: int| 0 <= k < w.len() implies (#[trigger] w[k]).id == v[up(k)].id && w[k].capability == v[up(k)].capability by {}
    assert(distinct(w));
    assert(no_gaps(w)) by {
        assert forall|k: int, l: int| 0 <= k && l == k + 1 && l < w.len() implies (#[trigger] w[l]).depth <= (#[trigger] w[k]).depth + 1 by {
            if k + 1 == i {
                assert(v[i].depth <= v[k].depth + 1);
                assert(v[i + 1].depth <= v[i].depth + 1);
                if !below(v, i, i + 1) { assert(v[i + 1].depth <= v[i].depth); }
            } else if k >= i {
                assert(v[k + 2].depth <= v[k + 1].depth + 1);
                if below(v, i, k + 1) && !below(v, i, k + 2) {
                    assert(v[k + 2].depth <= v[i].depth);
                }
                if below(v, i, k + 2) { assert(below(v, i, k + 1)); }
            }
        }
        assert forall|k: int| 0 <= k < w.len() implies (#[trigger] w[k]).depth >= 0 by {
            if k >= i && below(v, i, k + 1) { assert(v[k + 1].depth > v[i].depth); }
        }
        if w.len() > 0 && i == 0 {
            assert(v[1].depth <= v[0].depth + 1);
            if v[1].depth == 1 { assert(below(v, 0, 1)); }
        }
    }
    assert forall|k: int, l: int| 0 <= k < l < w.len() implies (below(w, k, l) <==> below(v, up(k), up(l))) by {
        same_below(v, i, k, l);
    }
    assert forall|id: CellId| #[trigger] listed(w, id) implies listed(v, id) && w[place(w, id)].capability == v[place(v, id)].capability
        && place(v, id) == up(place(w, id)) by {
        placed(v, up(place(w, id)));
    }
    assert forall|a: CellId, b: CellId| listed(w, a) && listed(w, b) implies (#[trigger] descends(w, a, b) <==> descends(v, a, b)) by {
        let (k, l) = (place(w, a), place(w, b));
        assert(up(k) == place(v, a) && up(l) == place(v, b));
        assert(k < l <==> up(k) < up(l));
    }
    assert forall|id: CellId| listed(v, id) && id != v[i].id implies #[trigger] listed(w, id) by {
        let k = place(v, id);
        assert(at(w, if k < i { k } else { k - 1 }, id));
    }
}

proof fn deletes_fit<C: Authority>(v: Seq<Entry<C>>, i: int)
    requires valid(v), all_fit(v), 0 <= i < v.len(),
    ensures all_fit(without(v, i)),
{
    reveal(all_fit);
    let w = without(v, i);
    let up = |k: int| if k < i { k } else { k + 1 };
    assert forall|k: int| 0 <= k < w.len() implies (#[trigger] w[k]).capability.good() by {
        assert(v[up(k)].capability.good());
    }
    assert forall|k: int, l: int| 0 <= k < l < w.len() implies (#[trigger] w[k]).capability.fits((#[trigger] w[l]).capability, below(w, k, l)) by {
        same_below(v, i, k, l);
        assert(v[up(k)].capability.fits(v[up(l)].capability, below(v, up(k), up(l))));
    }
}

/// Whether a capability that is made of the one at `i` fits.
pub open spec fn child_fits<C: Authority>(v: Seq<Entry<C>>, i: int, new: C) -> bool {
    &&& new.good()
    &&& forall|k: int| 0 <= k <= i ==> (#[trigger] v[k]).capability.fits(new, k == i || below(v, k, i))
    &&& forall|k: int| i < k < v.len() ==> new.fits((#[trigger] v[k]).capability, false)
}

proof fn copies_fit<C: Authority>(v: Seq<Entry<C>>, i: int, new: Entry<C>)
    requires valid(v), all_fit(v), 0 <= i < v.len(), new.depth == v[i].depth + 1, !listed(v, new.id), child_fits(v, i, new.capability),
    ensures all_fit(v.insert(i + 1, new)),
{
    let w = v.insert(i + 1, new);
    assert forall|k: int, l: int| 0 <= k < l < w.len() implies (#[trigger] w[k]).capability.fits((#[trigger] w[l]).capability, below(w, k, l)) by {
        copy_fits(v, i, new, k, l);
    }
    assert forall|k: int| 0 <= k < w.len() implies (#[trigger] w[k]).capability.good() by {
        reveal(all_fit);
        if k <= i { assert(w[k] == v[k]); } else if k > i + 1 { assert(w[k] == v[k - 1]); }
    }
    reveal(all_fit);
}

#[verifier::spinoff_prover]
proof fn copy_fits<C: Authority>(v: Seq<Entry<C>>, i: int, new: Entry<C>, k: int, l: int)
    requires
        valid(v), all_fit(v), 0 <= i < v.len(), new.depth == v[i].depth + 1, !listed(v, new.id), child_fits(v, i, new.capability),
        0 <= k < l <= v.len(),
    ensures ({
        let w = v.insert(i + 1, new);
        w[k].capability.fits(w[l].capability, below(w, k, l))
    }),
{
    let w = v.insert(i + 1, new);
    let down = |k: int| if k <= i { k } else { k - 1 };
    if k == i + 1 {
        assert(w[l] == v[l - 1]);
        if below(w, k, l) {
            assert(w[i + 2].depth > w[i + 1].depth);
            assert(w[i + 2] == v[i + 1]);
            assert(v[i + 1].depth <= v[i].depth + 1);
        }
    } else if l == i + 1 {
        assert(w[k] == v[k]);
        if below(w, k, l) && k < i {
            assert forall|m: int| k < m <= i implies (#[trigger] v[m]).depth > v[k].depth by { assert(w[m] == v[m]); }
        }
        if below(v, k, i) || k == i {
            assert forall|m: int| k < m <= l implies (#[trigger] w[m]).depth > w[k].depth by {
                if m <= i { assert(w[m] == v[m]); } else if k < i { assert(v[i].depth > v[k].depth); }
            }
        }
        assert(v[k].capability.fits(new.capability, k == i || below(v, k, i)));
    } else {
        assert(valid(w) && without(w, i + 1) == v) by { copy_undone(v, i, new); }
        same_below(w, i + 1, down(k), down(l));
        assert(v[down(k)].capability.fits(v[down(l)].capability, below(v, down(k), down(l)))) by { reveal(all_fit); }
        assert(w[k] == v[down(k)] && w[l] == v[down(l)]);
    }
}

/// Whether something else fits in the place of the one at `i`.
pub open spec fn still_fits<C: Authority>(v: Seq<Entry<C>>, i: int, new: C) -> bool {
    &&& new.good()
    &&& forall|k: int| 0 <= k < i ==> (#[trigger] v[k]).capability.fits(new, below(v, k, i))
    &&& forall|k: int| i < k < v.len() ==> new.fits((#[trigger] v[k]).capability, below(v, i, k))
}

/// One has got something else, which fits.
proof fn updates_fit<C: Authority>(v: Seq<Entry<C>>, w: Seq<Entry<C>>, i: int)
    requires
        all_fit(v), 0 <= i < v.len(), w.len() == v.len(), w[i].depth == v[i].depth,
        forall|k: int| 0 <= k < v.len() && k != i ==> #[trigger] w[k] == v[k],
        w[i].capability == v[i].capability || still_fits(v, i, w[i].capability),
    ensures all_fit(w),
{
    reveal(all_fit);
    assert forall|k: int, l: int| 0 <= k < l < w.len() implies (#[trigger] w[k]).capability.fits((#[trigger] w[l]).capability, below(w, k, l)) by {
        assert forall|m: int| 0 <= m < v.len() implies (#[trigger] v[m]).depth == (#[trigger] w[m]).depth by {}
        same_depths(v, w, k, l);
        assert(v[k].capability.fits(v[l].capability, below(v, k, l)));
    }
    assert forall|k: int| 0 <= k < w.len() implies (#[trigger] w[k]).capability.good() by { assert(v[k].capability.good()); }
}

/// One that is no copy has come, which fits.
proof fn pushes_fit<C: Authority>(v: Seq<Entry<C>>, new: Entry<C>)
    requires
        valid(v), all_fit(v), new.depth == 0, new.capability.good(),
        forall|k: int| 0 <= k < v.len() ==> (#[trigger] v[k]).capability.fits(new.capability, false),
    ensures all_fit(v.push(new)),
{
    reveal(all_fit);
    let w = v.push(new);
    let n = v.len() as int;
    assert forall|k: int, l: int| 0 <= k < l < w.len() implies (#[trigger] w[k]).capability.fits((#[trigger] w[l]).capability, below(w, k, l)) by {
        assert(w[k] == v[k]);
        if l == n {
            assert(v[k].depth >= 0);
            assert(!(w[n].depth > w[k].depth));
        } else {
            assert(v[k].capability.fits(v[l].capability, below(v, k, l)));
            if below(v, k, l) { assert forall|m: int| k < m <= l implies (#[trigger] w[m]).depth > w[k].depth by { assert(w[m] == v[m]); } }
            if below(w, k, l) { assert forall|m: int| k < m <= l implies (#[trigger] v[m]).depth > v[k].depth by { assert(w[m] == v[m]); } }
        }
    }
    assert forall|k: int| 0 <= k < w.len() implies (#[trigger] w[k]).capability.good() by { if k < n { assert(v[k].capability.good()); } }
}

proof fn same_below<C>(v: Seq<Entry<C>>, i: int, k: int, l: int)
    requires valid(v), 0 <= i < v.len(), 0 <= k < l < v.len() - 1,
    ensures below(without(v, i), k, l) <==> below(v, if k < i { k } else { k + 1 }, if l < i { l } else { l + 1 }),
{
    let w = without(v, i);
    let up = |k: int| if k < i { k } else { k + 1 };
    if below(v, up(k), up(l)) {
        assert forall|m: int| k < m <= l implies (#[trigger] w[m]).depth > w[k].depth by {
            assert(v[up(m)].depth > v[up(k)].depth);
            if k < i && m >= i {
                assert(v[i].depth > v[k].depth);
                if below(v, i, m + 1) { assert(v[m + 1].depth > v[i].depth); }
            }
            if k >= i && below(v, i, m + 1) { assert(below(v, i, k + 1)); }
            if k >= i && below(v, i, k + 1) && !below(v, i, m + 1) {
                let e = choose|e: int| i < e <= m + 1 && !((#[trigger] v[e]).depth > v[i].depth);
                assert(e > k + 1);
                assert(v[e].depth > v[k + 1].depth);
            }
        }
    }
    if below(w, k, l) {
        assert forall|m: int| up(k) < m <= up(l) implies (#[trigger] v[m]).depth > v[up(k)].depth by {
            if m == i {
                assert(w[i].depth > w[k].depth);
                assert(v[i + 1].depth <= v[i].depth + 1);
                if v[i + 1].depth > v[i].depth { assert(below(v, i, i + 1)); }
            } else {
                let n = if m < i { m } else { m - 1 };
                assert(w[n].depth > w[k].depth);
                if k >= i && below(v, i, k + 1) && !below(v, i, m) {
                    let e = choose|e: int| i < e <= m && !((#[trigger] v[e]).depth > v[i].depth);
                    assert(e > k + 1);
                    assert(w[e - 1].depth > w[k].depth);
                    assert(!below(v, i, e));
                    assert(v[k + 1].depth > v[i].depth);
                }
            }
        }
    }
}

// ---- That the slots are such a list

impl<'a, C: Authority> Forest<'a, C> {
    spec fn node(&self, i: int) -> Node<'a, C> {
        *self.nodes[self.order[i]].value()
    }

    pub closed spec fn view(&self) -> Seq<Entry<C>> {
        Seq::new(self.order.len(), |i: int| Entry {
            id: self.order[i],
            capability: self.node(i).capability->0,
            depth: self.node(i).depth as int,
        })
    }

    /// It is one of these, in use or not.
    pub closed spec fn knows(&self, id: CellId) -> bool {
        self.nodes.dom().contains(id)
    }

    spec fn linked(&self, i: int) -> bool {
        let node = self.node(i);
        &&& self.nodes.dom().contains(self.order[i])
        &&& node.capability is Some
        &&& match node.next {
            Some(next) => i + 1 < self.order.len() && next.id() == self.order[i + 1],
            None => i + 1 < self.order.len() ==> self.node(i + 1).depth == 0 && self.node(i + 1).previous is None,
        }
        &&& match node.previous {
            Some(previous) => i > 0 && previous.id() == self.order[i - 1] && self.node(i - 1).next is Some,
            None => i > 0 ==> self.node(i - 1).next is None,
        }
    }

    pub closed spec fn holds(&self) -> bool {
        &&& self.nodes.dom().len() <= u32::MAX
        &&& forall|id: CellId| #[trigger] self.nodes.dom().contains(id) ==> self.nodes[id].id() == id
        &&& forall|id: CellId| #[trigger] self.nodes.dom().contains(id) ==> {
            if self.nodes[id].value().capability is Some { self.order.contains(id) } else {
                self.nodes[id].value().previous is None && self.nodes[id].value().next is None
            }
        }
        &&& forall|i: int| 0 <= i < self.order.len() ==> #[trigger] self.linked(i)
        &&& valid(self@)
        &&& all_fit(self@)
    }

    pub proof fn is_fit(&self)
        requires self.holds(),
        ensures valid(self@), all_fit(self@),
    {
    }

    proof fn found(&self, id: CellId) -> (i: int)
        requires self.holds(), self.knows(id), self.nodes[id].value().capability is Some,
        ensures 0 <= i < self.order.len(), self.order[i] == id, i == place(self@, id), listed(self@, id), self.linked(i),
    {
        let i = choose|i: int| 0 <= i < self.order.len() && self.order[i] == id;
        assert(self@[i].id == id);
        placed(self@, i);
        i
    }

    /// There is room for the depth of one more.
    proof fn bounded(&self, id: CellId)
        requires self.holds(), self.knows(id), self.nodes[id].value().capability is None,
        ensures self.order.len() < u32::MAX, forall|i: int| 0 <= i < self.order.len() ==> (#[trigger] self@[i]).depth <= i, !self.order.contains(id),
    {
        assert forall|i: int| 0 <= i < self.order.len() implies self.order[i] != id by { assert(self.linked(i)); }
        assert(self.order.no_duplicates()) by {
            assert forall|i: int, j: int| 0 <= i < self.order.len() && 0 <= j < self.order.len() && i != j implies self.order[i] != self.order[j] by {
                assert(self@[i].id != self@[j].id);
            }
        }
        self.order.unique_seq_to_set();
        let used = self.order.to_set();
        assert(used.insert(id).subset_of(self.nodes.dom())) by {
            assert forall|x: CellId| used.contains(x) implies self.nodes.dom().contains(x) by {
                let i = choose|i: int| 0 <= i < self.order.len() && self.order[i] == x;
                assert(self.linked(i));
            }
        }
        vstd::set_lib::lemma_len_subset(used.insert(id), self.nodes.dom());
        assert forall|i: int| 0 <= i < self.order.len() implies (#[trigger] self@[i]).depth <= i by { self.shallow(i); }
    }

    proof fn shallow(&self, i: int)
        requires self.holds(), 0 <= i < self.order.len(),
        ensures self@[i].depth <= i,
        decreases i,
    {
        if i > 0 { self.shallow(i - 1); assert(self@[i].depth <= self@[i - 1].depth + 1); }
    }
}

/// What the kernel does as `revoke` empties slots.
pub trait Emptied<'a, C: Authority>: Sized {
    /// Whether `emptied` may delete further capabilities like this one.
    spec fn deletes(&self, capability: C) -> bool;

    fn stop(&self) -> bool;

    fn is_same(&self, a: &C, b: &C) -> bool;

    fn emptied(&self, slot: &'a Slot<'a, C>, capability: C, was_last: bool, Ghost(root): Ghost<CellId>, Tracked(forest): Tracked<&mut Forest<'a, C>>)
        requires
            old(forest).holds(),
            listed(old(forest)@, root),
        ensures
            final(forest).holds(),
            fewer(old(forest)@, final(forest)@),
            forall|id: CellId| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            listed(final(forest)@, root),
            forall|id: CellId| listed(old(forest)@, id) && !#[trigger] listed(final(forest)@, id) ==> self.deletes(old(forest)@[place(old(forest)@, id)].capability),
    ;
}

impl<'a, C> Slot<'a, C> {
    pub closed spec fn id(&self) -> CellId {
        self.node.id()
    }
}

/// Trusted: two that exist at once are the same if they are at the same place.
#[verifier::external_body]
#[inline(always)]
fn same<'a, C>(a: &Slot<'a, C>, b: &Slot<'a, C>) -> (r: bool)
    ensures r == (a.id() == b.id()),
{
    core::ptr::eq(a, b)
}

impl<'a, C: Authority> Slot<'a, C> {

    #[inline(always)]
    fn read<'b>(&'b self, Tracked(forest): Tracked<&'b Forest<'a, C>>) -> (node: &'b Node<'a, C>)
        requires forest.holds() || forest.nodes[self.id()].id() == self.id(), forest.knows(self.id()),
        ensures node == forest.nodes[self.id()].value(),
    {
        self.node.borrow(Tracked(forest.nodes.tracked_borrow(self.id())))
    }

    pub fn capability(&self, Tracked(forest): Tracked<&Forest<'a, C>>) -> (capability: Option<C>)
        requires forest.holds(), forest.knows(self.id()),
        ensures
            capability is Some <==> listed(forest@, self.id()),
            capability is Some ==> forest@[place(forest@, self.id())].capability == capability->0,
    {
        proof {
            if forest.nodes[self.id()].value().capability is Some { let _ = forest.found(self.id()); }
            else if listed(forest@, self.id()) { assert(forest.linked(place(forest@, self.id()))); }
        }
        self.read(Tracked(forest)).capability
    }

    #[inline(always)]
    pub fn is_used(&self, Tracked(forest): Tracked<&Forest<'a, C>>) -> (used: bool)
        requires forest.holds(), forest.knows(self.id()),
        ensures used == listed(forest@, self.id()),
    {
        proof {
            if forest.nodes[self.id()].value().capability is Some { let _ = forest.found(self.id()); }
            else if listed(forest@, self.id()) { assert(forest.linked(place(forest@, self.id()))); }
        }
        self.read(Tracked(forest)).capability.is_some()
    }

    /// For what a capability has by itself.
    pub fn set_capability(&self, capability: C, Tracked(forest): Tracked<&mut Forest<'a, C>>)
        requires
            old(forest).holds(), old(forest).knows(self.id()), listed(old(forest)@, self.id()),
            still_fits(old(forest)@, place(old(forest)@, self.id()), capability),
        ensures
            final(forest).holds(),
            forall|id: CellId| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            ({
                let i = place(old(forest)@, self.id());
                final(forest)@ == old(forest)@.update(i, Entry { capability, ..old(forest)@[i] })
            }),
    {
        let ghost i = place(forest@, self.id());
        proof { assert(forest.linked(i)); }
        let node = self.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(self.id())));
        node.capability = Some(capability);
        proof {
            assert(forest.nodes.dom() =~= old(forest).nodes.dom());
            assert forall|k: int| 0 <= k < forest.order.len() && k != i implies forest.order[k] != self.id() by {
                assert(old(forest)@[k].id != old(forest)@[i].id);
            }
            assert(forest@ =~= old(forest)@.update(i, Entry { capability, ..old(forest)@[i] }));
            let (v, w) = (old(forest)@, forest@);
            assert(w[i].capability == capability);
            assert(i == place(v, self.id()));
            updates_fit(v, w, i);
            assert forall|k: int| 0 <= k < forest.order.len() implies #[trigger] forest.linked(k) by {
                assert(old(forest).linked(k));
            }
        }
    }

    /// The slot is empty. The capability is no copy of another.
    pub fn put(&'a self, capability: C, Tracked(forest): Tracked<&mut Forest<'a, C>>)
        requires
            old(forest).holds(), old(forest).knows(self.id()), !listed(old(forest)@, self.id()),
            capability.good(),
            forall|k: int| 0 <= k < old(forest)@.len() ==> (#[trigger] old(forest)@[k]).capability.fits(capability, false),
        ensures
            final(forest).holds(),
            forall|id: CellId| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            final(forest)@ == old(forest)@.push(Entry { id: self.id(), capability, depth: 0 }),
    {
        proof {
            if forest.nodes[self.id()].value().capability is Some { let _ = forest.found(self.id()); }
            forest.bounded(self.id());
        }
        let node = self.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(self.id())));
        node.capability = Some(capability);
        node.depth = 0;
        proof {
            let n = old(forest).order.len() as int;
            forest.order = forest.order.push(self.id());
            assert(forest.nodes.dom() =~= old(forest).nodes.dom());
            assert(forest@ =~= old(forest)@.push(Entry { id: self.id(), capability, depth: 0 }));
            pushes_fit(old(forest)@, Entry { id: self.id(), capability, depth: 0 });
            assert forall|k: int| 0 <= k < n implies forest.node(k) == old(forest).node(k) && forest.order[k] != self.id() by {
                assert(old(forest).order.contains(old(forest).order[k]));
            }
            assert forall|k: int| 0 <= k < forest.order.len() implies #[trigger] forest.linked(k) by {
                if k < n { assert(old(forest).linked(k)); }
                if k == n && n > 0 { assert(old(forest).linked(n - 1)); }
            }
            assert forall|id: CellId| #[trigger] forest.nodes.dom().contains(id) && forest.nodes[id].value().capability is Some implies forest.order.contains(id) by {
                if id == self.id() { assert(forest.order[n] == id); } else {
                    let k = old(forest).found(id);
                    assert(forest.order[k] == id);
                }
            }
        }
    }

    /// Puts a capability that was made of this one into an empty slot.
    #[verifier::spinoff_prover]
    #[verifier::rlimit(60)]
    pub fn insert_child(&'a self, to: &'a Self, capability: C, Tracked(forest): Tracked<&mut Forest<'a, C>>)
        requires
            old(forest).holds(), old(forest).knows(self.id()), old(forest).knows(to.id()),
            listed(old(forest)@, self.id()), !listed(old(forest)@, to.id()),
            child_fits(old(forest)@, place(old(forest)@, self.id()), capability),
        ensures
            final(forest).holds(),
            forall|id: CellId| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            ({
                let i = place(old(forest)@, self.id());
                final(forest)@ == old(forest)@.insert(i + 1, Entry { id: to.id(), capability, depth: old(forest)@[i].depth + 1 })
            }),
            fewer(final(forest)@, old(forest)@),
            descends(final(forest)@, self.id(), to.id()),
            forall|id: CellId| !descends(final(forest)@, to.id(), id),
    {
        let ghost i = place(forest@, self.id());
        proof {
            assert(forest.linked(i));
            if forest.nodes[to.id()].value().capability is Some { let _ = forest.found(to.id()); }
            forest.bounded(to.id());
            assert(forest@[i].depth <= i);
            if i + 1 < forest.order.len() { assert(forest.linked(i + 1)); }
        }
        let this = self.read(Tracked(forest));
        let (depth, next) = (this.depth, this.next);
        let node = to.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(to.id())));
        node.capability = Some(capability);
        node.depth = depth + 1;
        node.previous = Some(self);
        node.next = next;
        self.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(self.id()))).next = Some(to);
        if let Some(next) = next {
            next.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(next.id()))).previous = Some(to);
        }
        proof {
            let o = old(forest);
            let n = o.order.len() as int;
            forest.order = o.order.insert(i + 1, to.id());
            assert(forest.nodes.dom() =~= o.nodes.dom());
            assert forall|k: int, l: int| 0 <= k < n && 0 <= l < n && k != l implies o.order[k] != o.order[l] by {
                assert(o@[k].id != o@[l].id);
            }
            assert forall|k: int| 0 <= k < n implies o.order[k] != to.id() by { assert(o.order.contains(o.order[k])); }
            assert(forest@ =~= o@.insert(i + 1, Entry { id: to.id(), capability, depth: o@[i].depth + 1 }));
            copies_one(o@, i, Entry { id: to.id(), capability, depth: o@[i].depth + 1 });
            copies_fit(o@, i, Entry { id: to.id(), capability, depth: o@[i].depth + 1 });
            assert forall|k: int| 0 <= k < forest.order.len() implies #[trigger] forest.linked(k) by {
                if k <= i { assert(o.linked(k)); if k > 0 { assert(o.linked(k - 1)); } }
                if k > i + 1 { assert(o.linked(k - 1)); if k < n { assert(o.linked(k)); } }
            }
            assert forall|id: CellId| #[trigger] forest.nodes.dom().contains(id) && forest.nodes[id].value().capability is Some implies forest.order.contains(id) by {
                if id == to.id() { assert(forest.order[i + 1] == id); } else {
                    let k = o.found(id);
                    assert(forest.order[if k <= i { k } else { k + 1 }] == id);
                }
            }
        }
    }

    /// Moves it to an empty slot, with its place among the copies.
    pub fn move_node(&'a self, to: &'a Self, Tracked(forest): Tracked<&mut Forest<'a, C>>)
        requires
            old(forest).holds(), old(forest).knows(self.id()), old(forest).knows(to.id()),
            listed(old(forest)@, self.id()), !listed(old(forest)@, to.id()),
        ensures
            final(forest).holds(),
            forall|id: CellId| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            ({
                let i = place(old(forest)@, self.id());
                final(forest)@ == old(forest)@.update(i, Entry { id: to.id(), ..old(forest)@[i] })
            }),
    {
        let ghost i = place(forest@, self.id());
        proof {
            assert(forest.linked(i));
            if forest.nodes[to.id()].value().capability is Some { let _ = forest.found(to.id()); }
            forest.bounded(to.id());
            if i + 1 < forest.order.len() { assert(forest.linked(i + 1)); }
            if i > 0 { assert(forest.linked(i - 1)); }
            assert forall|k: int, l: int| 0 <= k < forest.order.len() && 0 <= l < forest.order.len() && k != l implies forest.order[k] != forest.order[l] by {
                assert(forest@[k].id != forest@[l].id);
            }
        }
        let this = self.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(self.id())));
        let (capability, depth, previous, next) = (this.capability, this.depth, this.previous, this.next);
        this.capability = None;
        this.previous = None;
        this.next = None;
        let node = to.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(to.id())));
        node.capability = capability;
        node.depth = depth;
        node.previous = previous;
        node.next = next;
        if let Some(previous) = previous {
            previous.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(previous.id()))).next = Some(to);
        }
        if let Some(next) = next {
            next.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(next.id()))).previous = Some(to);
        }
        proof {
            let o = old(forest);
            forest.order = o.order.update(i, to.id());
            assert(forest.nodes.dom() =~= o.nodes.dom());
            assert forall|k: int| 0 <= k < o.order.len() implies o.order[k] != to.id() by { assert(o.order.contains(o.order[k])); }
            assert(forest@ =~= o@.update(i, Entry { id: to.id(), ..o@[i] }));
            updates_fit(o@, forest@, i);
            assert forall|k: int| 0 <= k < forest.order.len() implies #[trigger] forest.linked(k) by {
                assert(o.linked(k));
                if k > 0 { assert(o.linked(k - 1)); }
                if k + 1 < o.order.len() { assert(o.linked(k + 1)); }
            }
            assert forall|id: CellId| #[trigger] forest.nodes.dom().contains(id) && forest.nodes[id].value().capability is Some implies forest.order.contains(id) by {
                if id == to.id() { assert(forest.order[i] == id); } else {
                    let k = o.found(id);
                    assert(forest.order[k] == id);
                }
            }
        }
    }

    /// The first that descends from it.
    #[inline(always)]
    fn child(&self, Tracked(forest): Tracked<&Forest<'a, C>>) -> (child: Option<&'a Self>)
        requires forest.holds(), forest.knows(self.id()), listed(forest@, self.id()),
        ensures ({
            let i = place(forest@, self.id());
            match child {
                Some(child) => below(forest@, i, i + 1) && forest@[i + 1].id == child.id() && listed(forest@, child.id()) && place(forest@, child.id()) == i + 1 && forest.knows(child.id()),
                None => forall|j: int| !below(forest@, i, j),
            }
        }),
    {
        let ghost i = place(forest@, self.id());
        proof {
            assert(forest.linked(i));
            if i + 1 < forest.order.len() { assert(forest.linked(i + 1)); placed(forest@, i + 1); assert(forest@[i + 1].depth >= 0 && forest@[i].depth >= 0); }
        }
        let this = self.read(Tracked(forest));
        if let Some(next) = this.next {
            if next.read(Tracked(forest)).depth > this.depth {
                return Some(next);
            }
        }
        proof {
            assert forall|j: int| !below(forest@, i, j) by {
                if below(forest@, i, j) { assert(forest@[i + 1].depth > forest@[i].depth); }
            }
        }
        None
    }

    pub fn has_child(&self, Tracked(forest): Tracked<&Forest<'a, C>>) -> (r: bool)
        requires forest.holds(), forest.knows(self.id()), listed(forest@, self.id()),
        ensures r == exists|b: CellId| descends(forest@, self.id(), b),
    {
        let child = self.child(Tracked(forest));
        proof { if let Some(child) = child { assert(descends(forest@, self.id(), child.id())); } }
        child.is_some()
    }

    /// Empties it. Its children become those of its parent, or each the first of a tree of its
    /// own if it has none.
    pub fn remove(&'a self, Tracked(forest): Tracked<&mut Forest<'a, C>>)
        requires old(forest).holds(), old(forest).knows(self.id()), listed(old(forest)@, self.id()),
        ensures
            final(forest).holds(),
            forall|id: CellId| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            final(forest)@ == without(old(forest)@, place(old(forest)@, self.id())),
            fewer(old(forest)@, final(forest)@),
            !listed(final(forest)@, self.id()),
    {
        let ghost o = *forest;
        let ghost i = place(o@, self.id());
        let ghost mut k = i + 1;
        proof {
            assert(o.linked(i));
            assert forall|k: int, l: int| 0 <= k < o.order.len() && 0 <= l < o.order.len() && k != l implies o.order[k] != o.order[l] by {
                assert(o@[k].id != o@[l].id);
            }
        }
        let this = self.read(Tracked(forest));
        let depth = this.depth;
        let mut descendant = this.next;
        while let Some(slot) = descendant
            invariant
                o.holds(), i == place(o@, self.id()), 0 <= i < k <= o.order.len(), o.order[i] == self.id(),
                depth == o.node(i).depth,
                forest.order == o.order, forest.nodes.dom() == o.nodes.dom(),
                descendant == o.node(k - 1).next,
                forall|k: int, l: int| 0 <= k < o.order.len() && 0 <= l < o.order.len() && k != l ==> o.order[k] != o.order[l],
                forall|l: int| i < l < k ==> below(o@, i, l),
                forall|l: int| 0 <= l < o.order.len() ==> #[trigger] forest.node(l) == (Node { depth: (o.node(l).depth - if i < l < k { 1int } else { 0int }) as u32, ..o.node(l) }),
                forall|id: CellId| #[trigger] o.nodes.dom().contains(id) ==> forest.nodes[id].id() == id && (!o.order.contains(id) ==> forest.nodes[id] == o.nodes[id]),
            ensures
                k < o.order.len() ==> !below(o@, i, k) || descendant is None,
            decreases o.order.len() - k,
        {
            proof {
                assert(o.linked(k - 1));
                assert(o.linked(k));
                assert(forest.node(k) == o.node(k));
                assert(o@[k].depth == o.node(k).depth && o@[i].depth == o.node(i).depth);
            }
            if slot.read(Tracked(forest)).depth <= depth {
                proof { assert(!(o@[k].depth > o@[i].depth)); }
                break;
            }
            let ghost before = *forest;
            let node = slot.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(slot.id())));
            // Without this it would seem to descend from what is before this slot.
            node.depth = node.depth - 1;
            descendant = node.next;
            proof {
                assert(below(o@, i, k)) by {
                    assert forall|m: int| i < m <= k implies (#[trigger] o@[m]).depth > o@[i].depth by {
                        if m < k { assert(below(o@, i, m)); }
                    }
                }
                let j = k;
                k = k + 1;
                assert(forest.nodes.dom() =~= o.nodes.dom());
                assert(forest.order == o.order && o.order[j] == slot.id());
                assert forall|l: int| 0 <= l < o.order.len() implies #[trigger] forest.node(l) ==
                    (Node { depth: (o.node(l).depth - if i < l < k { 1int } else { 0int }) as u32, ..o.node(l) }) by {
                    assert(o.linked(l));
                    assert(before.node(l) == (Node { depth: (o.node(l).depth - if i < l < j { 1int } else { 0int }) as u32, ..o.node(l) }));
                    if l != j {
                        assert(o.order[l] != o.order[j]);
                        assert(forest.node(l) == before.node(l));
                    } else {
                        assert(before.node(j) == o.node(j));
                        assert(o@[j].depth > o@[i].depth && o@[i].depth >= 0);
                        assert(forest.node(j).depth == o.node(j).depth - 1);
                    }
                }
            }
        }
        proof {
            if k < o.order.len() && descendant is None {
                assert(o.linked(k - 1));
                assert(o@[k].depth == 0 && o@[i].depth >= 0);
                assert(!below(o@, i, k));
            }
            assert forall|l: int| 0 <= l < o.order.len() implies (i < l < k <==> below(o@, i, l)) by {
                if l >= k && below(o@, i, l) { assert(below(o@, i, k)); }
            }
        }
        self.unlink(Ghost(o), Ghost(i), Tracked(forest));
        proof { deletes_one(o@, i); }
    }

    /// Takes it out of the list. The depths are those that they are to be then.
    #[verifier::spinoff_prover]
    #[verifier::rlimit(60)]
    #[inline(always)]
    fn unlink(&self, Ghost(o): Ghost<Forest<'a, C>>, Ghost(i): Ghost<int>, Tracked(forest): Tracked<&mut Forest<'a, C>>)
        requires
            o.holds(), i == place(o@, self.id()), listed(o@, self.id()), o.knows(self.id()),
            old(forest).order == o.order, old(forest).nodes.dom() == o.nodes.dom(),
            forall|l: int| 0 <= l < o.order.len() ==> #[trigger] old(forest).node(l) == (Node { depth: (o.node(l).depth - if below(o@, i, l) { 1int } else { 0int }) as u32, ..o.node(l) }),
            forall|id: CellId| #[trigger] o.nodes.dom().contains(id) ==> old(forest).nodes[id].id() == id && (!o.order.contains(id) ==> old(forest).nodes[id] == o.nodes[id]),
        ensures
            final(forest).holds(),
            forall|id: CellId| o.knows(id) == #[trigger] final(forest).knows(id),
            final(forest)@ == without(o@, i),
    {
        proof {
            assert(o.linked(i));
            assert(forest.node(i) == (Node { depth: o.node(i).depth, ..o.node(i) }));
            if i + 1 < o.order.len() { assert(o.linked(i + 1)); assert(o@[i + 1].id != o@[i].id); }
            if i > 0 { assert(o.linked(i - 1)); assert(o@[i - 1].id != o@[i].id); }
        }
        let node = self.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(self.id())));
        let (previous, next) = (node.previous, node.next);
        node.capability = None;
        node.previous = None;
        node.next = None;
        if let Some(previous) = previous {
            previous.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(previous.id()))).next = next;
        }
        if let Some(next) = next {
            next.node.borrow_mut(Tracked(forest.nodes.tracked_borrow_mut(next.id()))).previous = previous;
        }
        proof {
            let n = o.order.len() as int;
            let w = without(o@, i);
            deletes_one(o@, i);
            deletes_fit(o@, i);
            forest.order = o.order.remove(i);
            assert(forest.nodes.dom() =~= o.nodes.dom());
            assert forall|k: int, l: int| 0 <= k < n && 0 <= l < n && k != l implies o.order[k] != o.order[l] by {
                assert(o@[k].id != o@[l].id);
            }
            assert forall|k: int| 0 <= k < n - 1 implies #[trigger] forest@[k] == w[k] by {
                let u = if k < i { k } else { k + 1 };
                assert(o.linked(u));
                assert(old(forest).node(u).depth == (o.node(u).depth - if below(o@, i, u) { 1int } else { 0int }) as u32);
                if below(o@, i, u) { assert(o@[u].depth > o@[i].depth); assert(o@[i].depth >= 0); }
                assert(forest.order[k] == o.order[u]);
            }
            assert(forest@ =~= w);
            assert forall|k: int| 0 <= k < forest.order.len() implies #[trigger] forest.linked(k) by {
                let u = if k < i { k } else { k + 1 };
                assert(o.linked(u));
                assert(old(forest).node(u).capability == o.node(u).capability);
                if u > 0 { assert(o.linked(u - 1)); assert(old(forest).node(u - 1).next == o.node(u - 1).next); }
                if u + 1 < n { assert(o.linked(u + 1)); assert(old(forest).node(u + 1).previous == o.node(u + 1).previous); }
                if u + 2 < n { assert(o.linked(u + 2)); assert(old(forest).node(u + 2).previous == o.node(u + 2).previous); }
                if u > 1 { assert(o.linked(u - 2)); assert(old(forest).node(u - 2).next == o.node(u - 2).next); }
                if k + 1 < n - 1 { assert(w[k + 1].depth == forest.node(k + 1).depth); }
                if k + 1 == i && i + 1 < n && o.node(i).next is None { assert(!below(o@, i, i + 1)); }
                if k + 1 == i && i + 1 < n && o.node(i - 1).next is None { assert(o@[i].depth == 0); }
            }
            assert forall|id: CellId| #[trigger] forest.nodes.dom().contains(id) implies {
                if forest.nodes[id].value().capability is Some { forest.order.contains(id) } else {
                    forest.nodes[id].value().previous is None && forest.nodes[id].value().next is None
                }
            } by {
                if id == self.id() {
                } else if o.order.contains(id) {
                    let k = choose|k: int| 0 <= k < n && o.order[k] == id;
                    let l = if k < i { k } else { k - 1 };
                    assert(forest.order[l] == id);
                    assert(forest.linked(l));
                } else {
                    assert(old(forest).nodes[id] == o.nodes[id]);
                    if i > 0 { assert(o.order.contains(o.order[i - 1])); }
                    if i + 1 < n { assert(o.order.contains(o.order[i + 1])); }
                    assert(forest.nodes[id] == o.nodes[id]);
                }
            }
        }
    }

    pub fn is_last_by<E: Emptied<'a, C>>(&self, by: &E, Tracked(forest): Tracked<&Forest<'a, C>>) -> bool
        requires forest.holds(), forest.knows(self.id()), listed(forest@, self.id()),
    {
        let ghost i = place(forest@, self.id());
        proof {
            assert(forest.linked(i));
            if i + 1 < forest.order.len() { assert(forest.linked(i + 1)); }
            if i > 0 { assert(forest.linked(i - 1)); }
        }
        let this = self.read(Tracked(forest));
        let Some(capability) = &this.capability else { return false; };
        if let Some(previous) = this.previous {
            if let Some(of) = &previous.read(Tracked(forest)).capability {
                if by.is_same(of, capability) { return false; }
            }
        }
        if let Some(next) = this.next {
            if let Some(of) = &next.read(Tracked(forest)).capability {
                if by.is_same(of, capability) { return false; }
            }
        }
        true
    }

    /// Deletes all that descends from it. That may take long, so after so many it asks whether
    /// to stop. It returns whether it has finished; if not, it is to be called again.
    pub fn revoke_by<E: Emptied<'a, C>>(&'a self, by: &E, at_once: usize, Tracked(forest): Tracked<&mut Forest<'a, C>>) -> (finished: bool)
        requires old(forest).holds(), old(forest).knows(self.id()), listed(old(forest)@, self.id()), at_once > 0,
        ensures
            final(forest).holds(),
            forall|id: CellId| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            // Nothing has changed for those that are left.
            fewer(old(forest)@, final(forest)@),
            listed(final(forest)@, self.id()),
            // Only what was to go has gone.
            forall|id: CellId| listed(old(forest)@, id) && !#[trigger] listed(final(forest)@, id) ==>
                descends(old(forest)@, self.id(), id) || by.deletes(old(forest)@[place(old(forest)@, id)].capability),
            // All that was to go has gone.
            finished ==> forall|id: CellId| !descends(final(forest)@, self.id(), id),
    {
        let ghost v = forest@;
        let mut deleted: usize = 0;
        let mut at = self;
        loop
            invariant
                v == old(forest)@, forest.holds(),
                forall|id: CellId| old(forest).knows(id) == #[trigger] forest.knows(id),
                fewer(v, forest@), listed(forest@, self.id()), forest.knows(self.id()),
                forall|id: CellId| listed(v, id) && !#[trigger] listed(forest@, id) ==>
                    descends(v, self.id(), id) || by.deletes(v[place(v, id)].capability),
                listed(forest@, at.id()), forest.knows(at.id()),
                at.id() == self.id() || descends(forest@, self.id(), at.id()),
                deleted <= at_once, at_once > 0,
            decreases forest@.len(),
        {
            // Down to one that nothing descends from. So the parents of those that are left are
            // always there, also when this stops.
            while let Some(child) = at.child(Tracked(forest))
                invariant
                    forest.holds(), listed(forest@, self.id()),
                    listed(forest@, at.id()), forest.knows(at.id()),
                    at.id() == self.id() || descends(forest@, self.id(), at.id()),
                ensures
                    forall|j: int| !below(forest@, place(forest@, at.id()), j),
                decreases forest@.len() - place(forest@, at.id()),
            {
                proof {
                    let (r, i) = (place(forest@, self.id()), place(forest@, at.id()));
                    assert(below(forest@, r, i + 1)) by {
                        assert(forest@[i + 1].depth > forest@[i].depth);
                    }
                }
                at = child;
            }
            if same(at, self) {
                return true;
            }
            if deleted == at_once {
                if by.stop() {
                    return false;
                }
                deleted = 0;
            }
            let ghost o = *forest;
            let ghost i = place(o@, at.id());
            let ghost r = place(o@, self.id());
            proof {
                assert(o.linked(i));
                assert(o.linked(i - 1));
                assert(o@[i].depth > o@[r].depth && o@[r].depth >= 0);
                deletes_one(o@, i);
            }
            let was_last = at.is_last_by(by, Tracked(forest));
            let this = at.read(Tracked(forest));
            let (capability, previous) = (this.capability, this.previous);
            at.unlink(Ghost(o), Ghost(i), Tracked(forest));
            deleted = deleted + 1;
            let ghost m = *forest;
            proof {
                fewer_twice(v, o@, m@);
                assert(listed(m@, self.id()));
                placed(o@, i - 1);
                assert(previous->0.id() == o@[i - 1].id);
                if i - 1 != r { assert(descends(o@, self.id(), previous->0.id())) by {
                    assert(below(o@, r, i - 1)) by {
                        assert forall|k: int| r < k <= i - 1 implies (#[trigger] o@[k]).depth > o@[r].depth by {}
                    }
                } }
                assert(o@[i - 1].id != o@[i].id);
                assert(listed(m@, previous->0.id()));
                assert forall|id: CellId| listed(v, id) && !#[trigger] listed(m@, id) implies
                    descends(v, self.id(), id) || by.deletes(v[place(v, id)].capability) by {
                    if listed(o@, id) { assert(id == at.id()); assert(descends(o@, self.id(), id) <==> descends(v, self.id(), id)); }
                }
            }
            if let Some(capability) = capability {
                by.emptied(at, capability, was_last, Ghost(self.id()), Tracked(forest));
            }
            proof {
                fewer_twice(v, m@, forest@);
                assert forall|id: CellId| listed(v, id) && !#[trigger] listed(forest@, id) implies
                    descends(v, self.id(), id) || by.deletes(v[place(v, id)].capability) by {
                    if listed(m@, id) { assert(m@[place(m@, id)].capability == v[place(v, id)].capability); }
                }
                assert(m.knows(previous->0.id()));
            }
            // Which is its parent, or descends from that, if `emptied` has not deleted it too.
            at = match previous {
                Some(slot) => if slot.is_used(Tracked(forest)) {
                    proof {
                        if slot.id() != self.id() {
                            assert(descends(m@, self.id(), slot.id()));
                            assert(descends(forest@, self.id(), slot.id()));
                        }
                    }
                    slot
                } else { self },
                None => self,
            };
        }
    }
}

} // verus!

impl<'a, C: Authority> Slot<'a, C> {
    /// The proofs take it to be in their `Forest`.
    pub const EMPTY: Self = Self {
        node: PCell::new(Node {
            capability: None,
            depth: 0,
            previous: None,
            next: None,
        })
        .0,
    };
}

/// For tests, which look at the list itself.
#[cfg(any(test, kani))]
impl<'a, C> Slot<'a, C> {
    #[allow(clippy::mut_from_ref, reason = "as `Cell` would, for one statement")]
    pub fn raw(&self) -> &mut Node<'a, C> {
        self.node.borrow_mut(Tracked::assume_new())
    }
}
