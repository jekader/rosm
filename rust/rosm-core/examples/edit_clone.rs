//! Allocation profile of the edit snapshot clone.
//!
//! `cargo run --example edit_clone -- <file.osm.pbf>` reads an extract and
//! reports how many allocations and bytes a whole `DataSet` clone, each map
//! clone and one real `Editor` command make. The counters come from a
//! wrapping global allocator that is only switched on around the measured
//! operation, so the read itself is not counted.
//!
//! Timings live in the GUI harness (`rosm-gui --bench-edit`); allocation
//! counts do not depend on the optimisation level, so this example runs in a
//! plain dev build.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use rosm_core::Primitive;
use rosm_core::Editor;
struct Counting;

static ON: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static REALLOCS: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ON.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ON.load(Ordering::Relaxed) {
            REALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(new_size.saturating_sub(layout.size()) as u64, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

struct Counts {
    allocs: u64,
    reallocs: u64,
    bytes: u64,
}

fn measure<T>(f: impl FnOnce() -> T) -> (T, Counts) {
    ALLOCS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
    REALLOCS.store(0, Ordering::Relaxed);
    ON.store(true, Ordering::Relaxed);
    let start = Instant::now();
    let value = f();
    let elapsed = start.elapsed();
    ON.store(false, Ordering::Relaxed);
    let counts = Counts {
        allocs: ALLOCS.load(Ordering::Relaxed),
        reallocs: REALLOCS.load(Ordering::Relaxed),
        bytes: BYTES.load(Ordering::Relaxed),
    };
    black_box(&value);
    eprintln!(
        "  wall {:8.1} ms  allocs {:>9}  reallocs {:>7}  bytes {:>10}",
        elapsed.as_secs_f64() * 1000.0,
        counts.allocs,
        counts.reallocs,
        counts.bytes
    );
    (value, counts)
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: edit_clone <file.osm.pbf>");
    let path = PathBuf::from(path);
    let data = rosm_core::pbf::read_file(&path).expect("read extract");
    let (nodes, ways, relations) = (data.nodes.len(), data.ways.len(), data.relations.len());
    println!("{path:?}: {nodes} nodes, {ways} ways, {relations} relations");
    let node_strings = data
        .nodes
        .values()
        .map(|node| node.meta.timestamp.is_some() as usize + node.meta.user.is_some() as usize)
        .sum::<usize>();
    let way_strings = data
        .ways
        .values()
        .map(|way| {
            way.meta.timestamp.is_some() as usize
                + way.meta.user.is_some() as usize
                + way.tags.len()
        })
        .sum::<usize>();
    let members = data.relations.values().map(|relation| relation.members.len()).sum::<usize>();
    println!(
        "metadata strings: {node_strings} node timestamp/user, {way_strings} way timestamp/user/tag, \
         {members} relation members"
    );

    println!("whole DataSet clone");
    let (copy, _) = measure(|| data.clone());
    black_box(&copy);
    drop(copy);

    println!("nodes map clone");
    let (copy, _) = measure(|| data.nodes.clone());
    black_box(&copy);
    drop(copy);

    println!("ways map clone");
    let (copy, _) = measure(|| data.ways.clone());
    black_box(&copy);
    drop(copy);

    println!("relations map clone");
    let (copy, _) = measure(|| data.relations.clone());
    black_box(&copy);
    drop(copy);

    println!("order vectors clone");
    let (copy, _) = measure(|| {
        (
            data.node_order.clone(),
            data.way_order.clone(),
            data.relation_order.clone(),
        )
    });
    black_box(&copy);
    drop(copy);

    println!("clone 1,000 nodes as values");
    let (copy, _) = measure(|| data.nodes.values().take(1000).cloned().collect::<Vec<_>>());
    black_box(&copy);
    drop(copy);

    let node_id = *data.nodes.keys().next().expect("at least one node");
    let node = data.node(node_id).expect("node exists");
    let (lat, lon) = (node.lat, node.lon);
    let (way_id, split_node) = data
        .ways
        .iter()
        .find(|(_, way)| way.nodes.len() >= 4)
        .map(|(id, way)| (*id, way.nodes[way.nodes.len() / 2]))
        .expect("a way with at least four nodes");

    let mut editor = Editor::from_data(data);
    println!("Editor::move_node (snapshot + mutation + after snapshot)");
    let (_, counts) = measure(|| editor.move_node(node_id, lat + 0.0001, lon + 0.0001).unwrap());
    println!("  => {:.1} allocs per node", counts.allocs as f64 / nodes as f64);

    println!("Editor::undo");
    measure(|| editor.undo());

    println!("Editor::set_tag");
    measure(|| editor.set_tag(Primitive::Node(node_id), "rosm:bench", Some("yes")).unwrap());
    measure(|| editor.undo());

    println!("Editor::split_way");
    measure(|| editor.split_way(way_id, &[split_node]).unwrap());
    measure(|| editor.undo());

    println!("Editor::reverse_way");
    measure(|| editor.reverse_way(way_id).unwrap());
    measure(|| editor.undo());

    println!("Editor::add_node");
    measure(|| editor.add_node(lat, lon).unwrap());
    measure(|| editor.undo());
}
