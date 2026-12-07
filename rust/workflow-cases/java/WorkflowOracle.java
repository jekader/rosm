import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;

import org.openstreetmap.josm.actions.CombineWayAction;
import org.openstreetmap.josm.actions.JoinAreasAction;
import org.openstreetmap.josm.actions.ExpertToggleAction;
import org.openstreetmap.josm.actions.MergeNodesAction;
import org.openstreetmap.josm.actions.corrector.HeadlessReverseWay;
import org.openstreetmap.josm.command.*;
import org.openstreetmap.josm.data.UndoRedoHandler;
import org.openstreetmap.josm.data.coor.LatLon;
import org.openstreetmap.josm.data.osm.*;
import org.openstreetmap.josm.data.preferences.JosmBaseDirectories;
import org.openstreetmap.josm.data.projection.ProjectionRegistry;
import org.openstreetmap.josm.data.projection.Projections;
import org.openstreetmap.josm.data.preferences.JosmUrls;
import org.openstreetmap.josm.gui.progress.NullProgressMonitor;
import org.openstreetmap.josm.io.*;
import org.openstreetmap.josm.spi.preferences.Config;
import org.openstreetmap.josm.spi.preferences.MemoryPreferences;
import org.openstreetmap.josm.tools.Pair;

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
