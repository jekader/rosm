import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;

import org.openstreetmap.josm.actions.ExpertToggleAction;
import org.openstreetmap.josm.data.osm.*;
import org.openstreetmap.josm.data.preferences.JosmBaseDirectories;
import org.openstreetmap.josm.data.preferences.JosmUrls;
import org.openstreetmap.josm.data.projection.ProjectionRegistry;
import org.openstreetmap.josm.data.projection.Projections;
import org.openstreetmap.josm.data.validation.*;
import org.openstreetmap.josm.gui.MainApplication;
import org.openstreetmap.josm.gui.layer.OsmDataLayer;
import org.openstreetmap.josm.gui.mappaint.MapPaintStyles;
import org.openstreetmap.josm.gui.tagging.presets.TaggingPresets;
import org.openstreetmap.josm.gui.progress.NullProgressMonitor;
import org.openstreetmap.josm.io.*;
import org.openstreetmap.josm.spi.preferences.Config;
import org.openstreetmap.josm.spi.preferences.MemoryPreferences;
import org.openstreetmap.josm.tools.Http1Client;
import org.openstreetmap.josm.tools.HttpClient;
import org.openstreetmap.josm.tools.Territories;

/**
 * Runs JOSM's own validator headless over one OSM file and prints every {@link TestError}
 * as one TSV line:
 *
 * <pre>test \t severity \t code \t primitives \t message \t description</pre>
 *
 * {@code primitives} is a comma-separated list of {@code n123,w45,r6} references sorted by
 * type and id. Rows are sorted canonically so the output can be diffed against ROSM's dump.
 *
 * Mirrors {@code ValidatorCLI.processFile} / {@code ValidationTask.realRun}, without the
 * GeoJSON writer (which groups and drops findings) and without the Swing progress window.
 */
public final class ValidatorDump {
    private ValidatorDump() {
    }

    public static void main(String[] args) throws Exception {
        System.setProperty("java.awt.headless", "true");
        Config.setPreferencesInstance(new MemoryPreferences());
        Config.setBaseDirectoriesProvider(JosmBaseDirectories.getInstance());
        Config.setUrlsProvider(JosmUrls.getInstance());
        HttpClient.setFactory(Http1Client::new);
        ProjectionRegistry.setProjection(Projections.getProjectionByCode("EPSG:3857"));
        ExpertToggleAction.getInstance().setExpert(true);
        Territories.initializeInternalData();

        OsmValidator.initialize();
        MapPaintStyles.readFromPreferences();
        // The GUI loads the tagging presets during startup; RelationChecker and
        // TagChecker read their role definitions from them. Load them here so the
        // harness matches the editor, not the preset-less ValidatorCLI.
        TaggingPresets.readFromPreferences();
        OsmValidator.initializeTests();

        Path input = Path.of(args[0]);
        DataSet ds;
        try (InputStream in = Files.newInputStream(input)) {
            ds = input.toString().endsWith(".pbf")
                    ? OsmPbfReader.parseDataSet(in, NullProgressMonitor.INSTANCE)
                    : OsmReader.parseDataSet(in, NullProgressMonitor.INSTANCE);
        }
        // Some tests (UntaggedWay) ask OsmDataManager for the active data set in
        // startTest(); OsmDataManager delegates to the layer manager, so add the
        // data as a layer like the file importer in ValidatorCLI does.
        OsmDataLayer layer = new OsmDataLayer(ds, "validation", null);
        MainApplication.getLayerManager().addLayer(layer);

        List<String> lines = new ArrayList<>();
        for (Test test : OsmValidator.getEnabledTests(false)) {
            test.setBeforeUpload(false);
            test.setPartialSelection(false);
            test.startTest(NullProgressMonitor.INSTANCE);
            test.visit(ds.allPrimitives());
            test.endTest();
            for (TestError error : test.getErrors()) {
                lines.add(row(test, error));
            }
            test.clear();
        }
        Collections.sort(lines);
        try (PrintWriter out = new PrintWriter(new OutputStreamWriter(
                new FileOutputStream(args[1]), StandardCharsets.UTF_8))) {
            for (String line : lines) {
                out.println(line);
            }
        }
        System.err.println("errors=" + lines.size());
        System.exit(0);
    }

    private static String row(Test test, TestError error) {
        List<String> refs = new ArrayList<>();
        for (OsmPrimitive p : error.getPrimitives()) {
            char kind = p instanceof Node ? 'n' : p instanceof Way ? 'w' : 'r';
            refs.add(kind + Long.toString(p.getUniqueId()));
        }
        Collections.sort(refs);
        return test.getName() + '\t'
                + error.getSeverity() + '\t'
                + String.join(",", refs) + '\t'
                + clean(error.getMessage()) + '\t'
                + clean(error.getDescription());
    }

    private static String clean(String value) {
        return value == null ? "" : value.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }
}
