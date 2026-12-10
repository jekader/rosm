import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;

import org.openstreetmap.josm.actions.AlignInCircleAction;
import org.openstreetmap.josm.actions.AlignInLineAction;
import org.openstreetmap.josm.actions.CombineWayAction;
import org.openstreetmap.josm.actions.CreateCircleAction;
import org.openstreetmap.josm.actions.CreateMultipolygonAction;
import org.openstreetmap.josm.actions.DistributeAction;
import org.openstreetmap.josm.actions.JoinAreasAction;
import org.openstreetmap.josm.actions.ExpertToggleAction;
import org.openstreetmap.josm.actions.MergeNodesAction;
import org.openstreetmap.josm.actions.MirrorAction;
import org.openstreetmap.josm.actions.OrthogonalizeAction;
import org.openstreetmap.josm.actions.SimplifyWayAction;
import org.openstreetmap.josm.actions.UnGlueAction;
import org.openstreetmap.josm.actions.corrector.HeadlessReverseWay;
import org.openstreetmap.josm.command.*;
import org.openstreetmap.josm.data.UndoRedoHandler;
import org.openstreetmap.josm.data.coor.LatLon;
import org.openstreetmap.josm.data.osm.*;
import org.openstreetmap.josm.data.preferences.JosmBaseDirectories;
import org.openstreetmap.josm.data.projection.ProjectionRegistry;
import org.openstreetmap.josm.data.projection.Projections;
import org.openstreetmap.josm.data.preferences.JosmUrls;
import org.openstreetmap.josm.gui.MainApplication;
import org.openstreetmap.josm.gui.layer.OsmDataLayer;
import org.openstreetmap.josm.gui.progress.NullProgressMonitor;
import org.openstreetmap.josm.io.*;
import org.openstreetmap.josm.spi.preferences.Config;
import org.openstreetmap.josm.spi.preferences.MemoryPreferences;
import org.openstreetmap.josm.tools.Pair;

import java.awt.event.ActionEvent;
import java.lang.reflect.Field;
import javax.swing.JPanel;

/**
 * Runs a small edit script through JOSM's own data model and command classes and prints a
 * canonical dump of the resulting data set. The Rust port runs the same script and is diffed
 * against this output.
 */
public final class WorkflowOracle {
    private final DataSet ds;
    private final Map<String, OsmPrimitive> symbols = new LinkedHashMap<>();
    private final UndoRedoHandler undo = UndoRedoHandler.getInstance();

    private WorkflowOracle(DataSet ds) {
        this.ds = ds;
        for (Node n : ds.getNodes()) symbols.put("n" + n.getUniqueId(), n);
        for (Way w : ds.getWays()) symbols.put("w" + w.getUniqueId(), w);
        for (Relation r : ds.getRelations()) symbols.put("r" + r.getUniqueId(), r);
    }

    public static void main(String[] args) throws Exception {
        System.setProperty("java.awt.headless", "true");
        Config.setPreferencesInstance(new MemoryPreferences());
        Config.setBaseDirectoriesProvider(JosmBaseDirectories.getInstance());
        Config.setUrlsProvider(JosmUrls.getInstance());
        ProjectionRegistry.setProjection(Projections.getProjectionByCode("EPSG:3857"));
        ExpertToggleAction.getInstance().setExpert(true);
        // Actions register their shortcuts against the main content pane. The oracle has no
        // GUI, so give the shortcut machinery a plain panel to register against.
        Field contentPane = MainApplication.class.getDeclaredField("contentPanePrivate");
        contentPane.setAccessible(true);
        contentPane.set(null, new JPanel());
        // Right/left-hand traffic data is normally loaded from the bundled boundaries at
        // startup; an empty area means right-hand traffic everywhere.
        java.lang.reflect.Method initialize = org.openstreetmap.josm.tools.RightAndLefthandTraffic.class
                .getDeclaredMethod("initialize", org.openstreetmap.josm.tools.DefaultGeoProperty.class);
        initialize.setAccessible(true);
        initialize.invoke(null, new org.openstreetmap.josm.tools.DefaultGeoProperty(Collections.emptyList()));
        // Deletion dialogs cannot be shown headless; answer them like a user accepting the
        // defaults (same approach as the join-areas cases).
        DeleteCommand.setDeletionCallback(new DeleteCommand.DeletionCallback() {
            public boolean checkAndConfirmOutlyingDelete(Collection<? extends OsmPrimitive> primitives,
                    Collection<? extends OsmPrimitive> ignore) {
                return true;
            }

            public boolean confirmRelationDeletion(Collection<Relation> relations) {
                return true;
            }

            public boolean confirmDeletionFromRelation(Collection<RelationToChildReference> references) {
                return true;
            }

            public boolean confirmDeletionFromRelation(Collection<RelationToChildReference> references,
                    Collection<Pair<Relation, Boolean>> parentsToDelete) {
                return true;
            }
        });

        Path input = Path.of(args[0]);
        Path script = Path.of(args[1]);
        DataSet ds;
        try (InputStream in = Files.newInputStream(input)) {
            ds = input.toString().endsWith(".pbf")
                    ? OsmPbfReader.parseDataSet(in, NullProgressMonitor.INSTANCE)
                    : OsmReader.parseDataSet(in, NullProgressMonitor.INSTANCE);
        }
        WorkflowOracle oracle = new WorkflowOracle(ds);
        for (String raw : Files.readAllLines(script, StandardCharsets.UTF_8)) {
            String line = raw.trim();
            if (line.isEmpty() || line.startsWith("#")) continue;
            oracle.run(line.split("\\s+"));
        }
        oracle.dump(new PrintWriter(new OutputStreamWriter(System.out, StandardCharsets.UTF_8), true));
        System.exit(0);
    }

    private OsmPrimitive ref(String symbol) {
        OsmPrimitive p = symbols.get(symbol);
        if (p == null) throw new IllegalArgumentException("unknown symbol " + symbol);
        return p;
    }

    private Node node(String symbol) {
        return (Node) ref(symbol);
    }

    private Way way(String symbol) {
        return (Way) ref(symbol);
    }

    private Relation relation(String symbol) {
        return (Relation) ref(symbol);
    }

    private ActionEvent actionEvent() {
        return new ActionEvent(new JPanel(), ActionEvent.ACTION_PERFORMED, "workflow");
    }

    /** Makes the fixture the active edit layer so JosmActions can reach it headlessly. */
    private void ensureLayer() {
        if (MainApplication.getLayerManager().getEditLayer() == null) {
            OsmDataLayer layer = new OsmDataLayer(ds, "workflow", null);
            MainApplication.getLayerManager().addLayer(layer);
            MainApplication.getLayerManager().setActiveLayer(layer);
        }
    }

    private List<OsmPrimitive> primitives(String[] t, int from) {
        List<OsmPrimitive> selection = new ArrayList<>();
        for (int i = from; i < t.length; i++) selection.add(ref(t[i]));
        return selection;
    }

    private List<Node> nodes(String[] t, int from) {
        List<Node> selection = new ArrayList<>();
        for (int i = from; i < t.length; i++) selection.add(node(t[i]));
        return selection;
    }

    private List<Way> ways(String[] t, int from) {
        List<Way> selection = new ArrayList<>();
        for (int i = from; i < t.length; i++) selection.add(way(t[i]));
        return selection;
    }

    private void run(String[] t) throws Exception {
        switch (t[0]) {
        case "add_node": {
            Node n = new Node(new LatLon(Double.parseDouble(t[2]), Double.parseDouble(t[3])));
            execute(new AddCommand(ds, n));
            symbols.put(t[1], n);
            break;
        }
        case "move_node": {
            Node n = node(t[1]);
            execute(new MoveCommand(n, new LatLon(Double.parseDouble(t[2]), Double.parseDouble(t[3]))));
            break;
        }
        case "tag_set": {
            execute(new ChangePropertyCommand(Collections.singleton(ref(t[1])), t[2], t[3]));
            break;
        }
        case "tag_remove": {
            execute(new ChangePropertyCommand(Collections.singleton(ref(t[1])), t[2], null));
            break;
        }
        case "draw_way": {
            Way w = new Way();
            List<Node> nodes = new ArrayList<>();
            for (int i = 2; i < t.length; i++) nodes.add(node(t[i]));
            w.setNodes(nodes);
            execute(new AddCommand(ds, w));
            symbols.put(t[1], w);
            break;
        }
        case "extend_way": {
            Way w = way(t[1]);
            List<Node> nodes = new ArrayList<>(w.getNodes());
            Node n = node(t[2]);
            if (t.length > 3 && t[3].equals("start")) {
                nodes.add(0, n);
            } else {
                nodes.add(n);
            }
            execute(new ChangeNodesCommand(w, nodes));
            break;
        }
        case "split_way": {
            Way w = way(t[1]);
            SplitWayCommand cmd = SplitWayCommand.split(w, Collections.singletonList(node(t[2])),
                    Collections.singleton(w));
            if (cmd == null) throw new IllegalStateException("cannot split");
            execute(cmd);
            List<Way> newWays = cmd.getNewWays();
            Way created = null;
            for (Way nw : newWays) {
                if (nw != w) created = nw;
            }
            if (created == null) throw new IllegalStateException("no new way from split");
            symbols.put(t[3], created);
            break;
        }
        case "combine_ways": {
            List<Way> ways = new ArrayList<>();
            for (int i = 1; i < t.length; i++) ways.add(way(t[i]));
            Pair<Way, Command> result = CombineWayAction.combineWaysWorker(ways);
            if (result == null) throw new IllegalStateException("cannot combine");
            execute(result.b);
            break;
        }
        case "reverse_way": {
            Way w = way(t[1]);
            // ReverseWayAction.reverseWay shows a correction dialog when there is anything to
            // correct; headless runs cannot show it, so apply the same corrections directly
            // (the preference tag-correction.reverse-way stays at its JOSM default, true).
            Collection<Command> commands = new ArrayList<>(HeadlessReverseWay.corrections(w));
            List<Node> nodesCopy = w.getNodes();
            Collections.reverse(nodesCopy);
            commands.add(new ChangeNodesCommand(w, new ArrayList<>(nodesCopy)));
            execute(new SequenceCommand("Reverse way", commands));
            break;
        }
        case "merge_nodes": {
            Node target = node(t[1]);
            List<Node> nodes = new ArrayList<>();
            nodes.add(target);
            for (int i = 2; i < t.length; i++) nodes.add(node(t[i]));
            Command cmd = MergeNodesAction.mergeNodes(nodes, target, target);
            if (cmd != null) execute(cmd);
            break;
        }
        case "join_areas": {
            // JoinAreasAction asks about outlying/incomplete data and relation deletion through
            // dialogs; answer them like a user accepting the defaults.
            for (Node n : ds.getNodes()) n.setReferrersDownloaded(true);
            for (Way w : ds.getWays()) w.setReferrersDownloaded(true);
            for (Relation r : ds.getRelations()) r.setReferrersDownloaded(true);
            DeleteCommand.setDeletionCallback(new DeleteCommand.DeletionCallback() {
                public boolean checkAndConfirmOutlyingDelete(Collection<? extends OsmPrimitive> p, Collection<? extends OsmPrimitive> ignore) { return true; }
                public boolean confirmRelationDeletion(Collection<Relation> relations) { return true; }
                public boolean confirmDeletionFromRelation(Collection<RelationToChildReference> references) { return true; }
            });
            List<Way> ways = new ArrayList<>();
            for (int i = 1; i < t.length; i++) ways.add(way(t[i]));
            new JoinAreasAction(false).join(ways);
            break;
        }
        case "delete": {
            execute(new DeleteCommand(Collections.singleton(ref(t[1]))));
            break;
        }
        case "undo":
            undo.undo();
            break;
        case "redo":
            undo.redo();
            break;
        case "save": {
            try (PrintWriter out = new PrintWriter(Files.newBufferedWriter(Path.of(t[1]), StandardCharsets.UTF_8))) {
                OsmWriter w = OsmWriterFactory.createOsmWriter(out, false, "0.6");
                w.header();
                w.writeContent(ds);
                w.footer();
            }
            break;
        }
        case "relation_add": {
            Relation r = relation(t[1]);
            List<RelationMember> members = new ArrayList<>(r.getMembers());
            members.add(new RelationMember(t[3], ref(t[2])));
            execute(new ChangeMembersCommand(r, members));
            break;
        }
        case "relation_add_at": {
            Relation r = relation(t[1]);
            int index = Integer.parseInt(t[2]);
            List<RelationMember> members = new ArrayList<>(r.getMembers());
            members.add(index, new RelationMember(t[4], ref(t[3])));
            execute(new ChangeMembersCommand(r, members));
            break;
        }
        case "relation_remove": {
            Relation r = relation(t[1]);
            List<RelationMember> members = new ArrayList<>(r.getMembers());
            List<Integer> indexes = new ArrayList<>();
            for (int i = 2; i < t.length; i++) indexes.add(Integer.parseInt(t[i]));
            indexes.sort(Collections.reverseOrder());
            for (int index : indexes) members.remove(index);
            execute(new ChangeMembersCommand(r, members));
            break;
        }
        case "relation_move": {
            Relation r = relation(t[1]);
            List<RelationMember> members = new ArrayList<>(r.getMembers());
            RelationMember member = members.remove(Integer.parseInt(t[2]));
            members.add(Integer.parseInt(t[3]), member);
            execute(new ChangeMembersCommand(r, members));
            break;
        }
        case "relation_role": {
            Relation r = relation(t[1]);
            execute(new ChangeRelationMemberRoleCommand(r, Integer.parseInt(t[2]), t[3]));
            break;
        }
        case "relation_type": {
            Relation r = relation(t[1]);
            int index = Integer.parseInt(t[2]);
            RelationMember old = r.getMember(index);
            OsmPrimitive target = ds.getPrimitiveById(old.getMember().getId(),
                    OsmPrimitiveType.fromApiTypeName(t[3]));
            if (target == null) throw new IllegalStateException("no " + t[3] + " " + old.getMember().getId());
            List<RelationMember> members = new ArrayList<>(r.getMembers());
            members.set(index, new RelationMember(old.getRole(), target));
            execute(new ChangeMembersCommand(r, members));
            break;
        }
        case "relation_sort": {
            Relation r = relation(t[1]);
            List<RelationMember> members = new ArrayList<>();
            for (int i = 2; i < t.length; i++) members.add(r.getMember(Integer.parseInt(t[i])));
            execute(new ChangeMembersCommand(r, members));
            break;
        }
        case "purge": {
            List<OsmPrimitive> selection = new ArrayList<>();
            for (OsmPrimitive p : ds.allPrimitives()) {
                if (p.isDeleted()) selection.add(p);
            }
            List<OsmPrimitive> additionally = new ArrayList<>();
            PurgeCommand cmd = PurgeCommand.build(selection, additionally);
            execute(cmd);
            break;
        }
        case "detach": {
            List<OsmPrimitive> selection = primitives(t, 1);
            List<Command> cmds = new ArrayList<>();
            for (Relation r : new ArrayList<>(ds.getRelations())) {
                List<RelationMember> members = new ArrayList<>(r.getMembers());
                boolean changed = members.removeIf(m -> selection.contains(m.getMember()));
                if (changed) cmds.add(new ChangeMembersCommand(r, members));
            }
            execute(new SequenceCommand("Remove from relations", cmds));
            break;
        }
        case "delete_refs": {
            execute(DeleteCommand.deleteWithReferences(primitives(t, 1), true));
            break;
        }
        case "delete_detaching": {
            execute(DeleteCommand.delete(primitives(t, 1), true));
            break;
        }
        case "create_multipolygon": {
            Pair<SequenceCommand, Relation> result =
                    CreateMultipolygonAction.createMultipolygonCommand(ways(t, 1), null);
            if (result == null) throw new IllegalStateException("cannot create multipolygon");
            execute(result.a);
            break;
        }
        case "update_multipolygon": {
            Relation r = relation(t[1]);
            Pair<SequenceCommand, Relation> result =
                    CreateMultipolygonAction.createMultipolygonCommand(ways(t, 2), r);
            if (result == null) throw new IllegalStateException("cannot update multipolygon");
            execute(result.a);
            break;
        }
        case "align_line": {
            List<Node> selection = nodes(t, 1);
            ds.setSelected(selection);
            Command cmd = new AlignInLineAction().buildCommand(ds);
            if (cmd != null) execute(cmd);
            break;
        }
        case "align_circle": {
            List<Node> selection = nodes(t, 1);
            for (Node n : selection) n.setReferrersDownloaded(true);
            ds.setSelected(selection);
            Command cmd = AlignInCircleAction.buildCommand(ds);
            if (cmd != null) execute(cmd);
            break;
        }
        case "create_circle": {
            ds.setSelected(nodes(t, 1));
            CreateCircleAction.runOn(ds);
            break;
        }
        case "orthogonalize": {
            execute(OrthogonalizeAction.orthogonalize(primitives(t, 1)));
            break;
        }
        case "distribute_nodes": {
            ensureLayer();
            ds.setSelected(nodes(t, 1));
            new DistributeAction().actionPerformed(actionEvent());
            break;
        }
        case "distribute_way": {
            ensureLayer();
            List<OsmPrimitive> selection = new ArrayList<>();
            selection.add(way(t[1]));
            for (int i = 2; i < t.length; i++) selection.add(node(t[i]));
            ds.setSelected(selection);
            new DistributeAction().actionPerformed(actionEvent());
            break;
        }
        case "join_node_way":
        case "join_node_way_move": {
            Node n = node(t[1]);
            Way w = way(t[2]);
            int index = Integer.parseInt(t[3]);
            List<Command> cmds = new ArrayList<>();
            if (t[0].equals("join_node_way_move")) {
                cmds.add(new MoveCommand(n, new LatLon(Double.parseDouble(t[4]), Double.parseDouble(t[5]))));
            }
            List<Node> wayNodes = new ArrayList<>(w.getNodes());
            wayNodes.add(index + 1, n);
            cmds.add(new ChangeNodesCommand(ds, w, wayNodes));
            execute(new SequenceCommand("Join node to way", cmds));
            break;
        }
        case "unglue":
        case "unglue_way": {
            ensureLayer();
            for (OsmPrimitive p : ds.allPrimitives()) p.setReferrersDownloaded(true);
            if (t[0].equals("unglue")) {
                ds.setSelected(node(t[1]));
            } else {
                ds.setSelected(node(t[1]), way(t[2]));
            }
            new UnGlueAction().actionPerformed(actionEvent());
            break;
        }
        case "simplify": {
            SequenceCommand cmd = SimplifyWayAction.createSimplifyCommand(
                    way(t[1]), Double.parseDouble(t[2]));
            if (cmd != null) execute(cmd);
            break;
        }
        case "split_segment": {
            Way w = way(t[1]);
            int index = Integer.parseInt(t[2]);
            Node inserted = new Node(new LatLon(Double.parseDouble(t[3]), Double.parseDouble(t[4])));
            List<Node> wayNodes = new ArrayList<>(w.getNodes());
            wayNodes.add(index + 1, inserted);
            List<Command> insert = new ArrayList<>();
            insert.add(new AddCommand(ds, inserted));
            insert.add(new ChangeNodesCommand(ds, w, wayNodes));
            execute(new SequenceCommand("Insert node", insert));
            SplitWayCommand split = SplitWayCommand.split(w,
                    Collections.singletonList(inserted), Collections.singleton(w));
            if (split == null) throw new IllegalStateException("cannot split");
            execute(split);
            Way created = null;
            for (Way nw : split.getNewWays()) {
                if (nw != w) created = nw;
            }
            if (created == null) throw new IllegalStateException("no new way from split");
            symbols.put(t[5], created);
            break;
        }
        case "delete_segment": {
            Way w = way(t[1]);
            List<Long> before = new ArrayList<>();
            for (Way existing : ds.getWays()) before.add(existing.getUniqueId());
            execute(DeleteCommand.deleteWaySegment(new WaySegment(w, Integer.parseInt(t[2]))));
            if (t.length > 3) {
                for (Way existing : ds.getWays()) {
                    if (!before.contains(existing.getUniqueId())) symbols.put(t[3], existing);
                }
            }
            break;
        }
        case "close_way": {
            Way w = way(t[1]);
            List<Node> wayNodes = new ArrayList<>(w.getNodes());
            wayNodes.add(wayNodes.get(0));
            execute(new ChangeNodesCommand(ds, w, wayNodes));
            break;
        }
        case "mirror": {
            ensureLayer();
            ds.setSelected(primitives(t, 1));
            new MirrorAction().actionPerformed(actionEvent());
            break;
        }
        default:
            throw new IllegalArgumentException("unknown command " + t[0]);
        }
    }

    private void execute(Command cmd) {
        undo.addNoRedraw(cmd, true);
    }

    private void dump(PrintWriter out) {
        out.println("dataset");
        List<Node> nodes = new ArrayList<>(ds.getNodes());
        List<Way> ways = new ArrayList<>(ds.getWays());
        List<Relation> relations = new ArrayList<>(ds.getRelations());
        nodes.sort(WorkflowOracle::byId);
        ways.sort(WorkflowOracle::byId);
        relations.sort(WorkflowOracle::byId);
        for (Node n : nodes) {
            out.print("node " + n.getUniqueId() + " " + fmt(n.lat()) + " " + fmt(n.lon()));
            out.print(tags(n));
            if (n.isDeleted()) out.print(" deleted");
            out.println();
        }
        for (Way w : ways) {
            out.print("way " + w.getUniqueId() + " ");
            for (int i = 0; i < w.getNodesCount(); i++) {
                if (i > 0) out.print(",");
                out.print(w.getNodeId(i));
            }
            out.print(tags(w));
            if (w.isDeleted()) out.print(" deleted");
            out.println();
        }
        for (Relation r : relations) {
            out.print("relation " + r.getUniqueId());
            for (int i = 0; i < r.getMembersCount(); i++) {
                out.print(" " + r.getMemberType(i).getAPIName() + ":" + r.getMemberId(i) + ":" + r.getRole(i));
            }
            out.print(tags(r));
            if (r.isDeleted()) out.print(" deleted");
            out.println();
        }
        out.println("undo " + undo.getUndoCommands().size());
        out.println("redo " + undo.getRedoCommands().size());
    }

    private static int byId(OsmPrimitive a, OsmPrimitive b) {
        long i1 = a.getUniqueId();
        long i2 = b.getUniqueId();
        if (i1 < 0 && i2 < 0) return Long.compare(i2, i1);
        return Long.compare(i1, i2);
    }

    private static String fmt(double v) {
        return String.format(Locale.ROOT, "%.7f", v);
    }

    private static String tags(OsmPrimitive p) {
        if (!p.hasKeys()) return "";
        List<Map.Entry<String, String>> entries = new ArrayList<>(p.getKeys().entrySet());
        entries.sort(Map.Entry.comparingByKey());
        StringBuilder b = new StringBuilder(" [");
        for (int i = 0; i < entries.size(); i++) {
            if (i > 0) b.append(",");
            b.append(entries.get(i).getKey()).append("=").append(entries.get(i).getValue());
        }
        return b.append("]").toString();
    }
}
