package org.openstreetmap.josm.actions.corrector;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Map.Entry;
import java.util.Set;

import org.openstreetmap.josm.command.ChangePropertyCommand;
import org.openstreetmap.josm.command.ChangeRelationMemberRoleCommand;
import org.openstreetmap.josm.command.Command;
import org.openstreetmap.josm.data.correction.RoleCorrection;
import org.openstreetmap.josm.data.correction.TagCorrection;
import org.openstreetmap.josm.data.osm.OsmPrimitive;
import org.openstreetmap.josm.data.osm.Way;

/**
 * Builds the tag and role correction commands of {@link ReverseWayTagCorrector} without the
 * confirmation dialog of {@code TagCorrector.applyCorrections}, which cannot run headless.
 *
 * <p>The workflow oracle enables the real {@code tag-correction.reverse-way} preference; this
 * class mirrors the "apply every offered change" answer a user gives in the dialog, using
 * JOSM's own correction computation and command classes.
 */
public final class HeadlessReverseWay {

    private HeadlessReverseWay() {
        // utility class
    }

    public static Collection<Command> corrections(Way way) {
        Map<OsmPrimitive, List<TagCorrection>> tagCorrectionsMap = ReverseWayTagCorrector.getTagCorrectionsMap(way);
        Map<OsmPrimitive, List<RoleCorrection>> roleCorrectionMap = new HashMap<>();
        List<RoleCorrection> roleCorrections = ReverseWayTagCorrector.getRoleCorrections(way);
        if (!roleCorrections.isEmpty()) {
            roleCorrectionMap.put(way, roleCorrections);
        }

        Collection<Command> commands = new ArrayList<>();
        for (Entry<OsmPrimitive, List<TagCorrection>> entry : tagCorrectionsMap.entrySet()) {
            OsmPrimitive primitive = entry.getKey();
            Set<String> keysChanged = new HashSet<>();
            Map<String, String> tagMap = new HashMap<>();
            for (TagCorrection tagCorrection : entry.getValue()) {
                if (tagCorrection.isKeyChanged() && !keysChanged.contains(tagCorrection.oldKey)) {
                    tagMap.put(tagCorrection.oldKey, null);
                }
                tagMap.put(tagCorrection.newKey, tagCorrection.newValue);
                keysChanged.add(tagCorrection.newKey);
            }
            if (!keysChanged.isEmpty()) {
                commands.add(new ChangePropertyCommand(primitive.getDataSet(),
                        Collections.singleton(primitive), tagMap));
            }
        }
        for (Entry<OsmPrimitive, List<RoleCorrection>> entry : roleCorrectionMap.entrySet()) {
            for (RoleCorrection roleCorrection : entry.getValue()) {
                commands.add(new ChangeRelationMemberRoleCommand(way.getDataSet(),
                        roleCorrection.relation, roleCorrection.position, roleCorrection.newRole));
            }
        }
        return commands;
    }
}
