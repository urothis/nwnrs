#include "nw_inc_nui"

// Current-build JUI fixture generator. The NWServer parity harness stages this
// source under the <=16-character runtime resref "jui_fixture_gen".

const string JUI_FIXTURE_MARKER = "NWNRS_JUI_FIXTURE_V1|";
const int JUI_FIXTURE_CHUNK_SIZE = 1000;

json JuiAppend(json jArray, json jValue)
{
    return JsonArrayInsert(jArray, jValue);
}

json JuiArray1(json jA)
{
    return JuiAppend(JsonArray(), jA);
}

json JuiArray2(json jA, json jB)
{
    return JuiAppend(JuiArray1(jA), jB);
}

json JuiArray3(json jA, json jB, json jC)
{
    return JuiAppend(JuiArray2(jA, jB), jC);
}

json JuiArray4(json jA, json jB, json jC, json jD)
{
    return JuiAppend(JuiArray3(jA, jB, jC), jD);
}

json JuiArray6(json jA, json jB, json jC, json jD, json jE, json jF)
{
    return JuiAppend(JuiAppend(JuiArray4(jA, jB, jC, jD), jE), jF);
}

// NUI rows and columns use flow layout. These helpers make the fixture intent
// explicit: controls are centered by flexible spacers, while the surrounding
// bordered panel has an authored size that is stable at every client
// resolution.
json JuiGap(float fHeight)
{
    return NuiHeight(NuiSpacer(), fHeight);
}

json JuiCenteredRow(json jContent, float fWidth, float fHeight)
{
    jContent = NuiWidth(jContent, fWidth);
    jContent = NuiHeight(jContent, fHeight);
    json jRow = NuiRow(JuiArray3(NuiSpacer(), jContent, NuiSpacer()));
    return NuiHeight(jRow, fHeight);
}

json JuiCenteredBox(json jContent, float fWidth, float fHeight)
{
    jContent = NuiWidth(jContent, fWidth);
    jContent = NuiHeight(jContent, fHeight);
    json jBox = NuiGroup(jContent, TRUE, NUI_SCROLLBARS_NONE);
    jBox = NuiWidth(jBox, fWidth);
    jBox = NuiHeight(jBox, fHeight);
    json jRow = JuiCenteredRow(jBox, fWidth, fHeight);
    return NuiCol(JuiArray3(NuiSpacer(), jRow, NuiSpacer()));
}

json JuiWindowDefaults(json jRoot, json jTitle, json jGeometry)
{
    return NuiWindow(
        jRoot,
        jTitle,
        jGeometry,
        JsonBool(TRUE),
        JsonBool(FALSE),
        JsonBool(TRUE),
        JsonBool(FALSE),
        JsonBool(TRUE),
        JsonBool(TRUE),
        JsonNull(),
        JsonNull(),
        JsonString("")
    );
}

json BuildMinimalWindow()
{
    json jLabel = NuiId(
        NuiLabel(
            JsonString("Hello from JUI"),
            JsonInt(NUI_HALIGN_CENTER),
            JsonInt(NUI_VALIGN_MIDDLE)
        ),
        "welcome_label"
    );
    json jPanelChildren = JsonArray();
    jPanelChildren = JuiAppend(jPanelChildren, NuiSpacer());
    jPanelChildren = JuiAppend(
        jPanelChildren,
        JuiCenteredRow(jLabel, 220.0, 36.0)
    );
    jPanelChildren = JuiAppend(jPanelChildren, NuiSpacer());
    json jRoot = JuiCenteredBox(NuiCol(jPanelChildren), 300.0, 120.0);
    return JuiWindowDefaults(
        jRoot,
        JsonString("Minimal Window"),
        NuiRect(-1.0, -1.0, 400.0, 240.0)
    );
}

json BuildStaticControls()
{
    json jRootChildren = JsonArray();

    json jHeading = NuiLabel(
        JsonString("Static control gallery"),
        JsonInt(NUI_HALIGN_CENTER),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jHeading = NuiId(jHeading, "gallery_heading");
    jHeading = NuiHeight(jHeading, 32.0);
    jHeading = NuiTooltip(jHeading, JsonString("Literal label and style properties"));
    jHeading = NuiStyleForegroundColor(jHeading, NuiColor(240, 190, 96, 255));
    jHeading = NuiStyleFont(jHeading, JsonString("(default)"));
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jHeading, 620.0, 32.0)
    );
    jRootChildren = JuiAppend(jRootChildren, JuiGap(6.0));

    json jText = NuiText(
        JsonString("This text widget has a border and automatic scrollbars."),
        TRUE,
        NUI_SCROLLBARS_AUTO
    );
    jText = NuiId(jText, "gallery_text");
    jText = NuiWidth(jText, 620.0);
    jText = NuiHeight(jText, 64.0);
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jText, 620.0, 64.0)
    );
    jRootChildren = JuiAppend(jRootChildren, JuiGap(6.0));

    json jButtons = JsonArray();
    json jButton = NuiId(NuiButton(JsonString("Button")), "gallery_button");
    jButton = NuiWidth(jButton, 150.0);
    jButton = NuiHeight(jButton, 34.0);
    jButton = NuiEncouraged(jButton, JsonBool(TRUE));
    jButton = NuiDisabledTooltip(jButton, JsonString("Disabled button explanation"));
    jButtons = JuiAppend(jButtons, jButton);
    jButtons = JuiAppend(
        jButtons,
        NuiHeight(
            NuiWidth(
                NuiId(NuiButtonImage(JsonString("nui_test")), "gallery_image_button"),
                120.0
            ),
            34.0
        )
    );
    jButtons = JuiAppend(
        jButtons,
        NuiId(
            NuiHeight(
                NuiWidth(NuiButtonSelect(JsonString("Select"), JsonBool(FALSE)), 150.0),
                34.0
            ),
            "gallery_select_button"
        )
    );
    json jButtonRow = NuiRow(jButtons);
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jButtonRow, 420.0, 34.0)
    );
    jRootChildren = JuiAppend(jRootChildren, JuiGap(6.0));

    json jValues = JsonArray();
    jValues = JuiAppend(
        jValues,
        NuiHeight(
            NuiWidth(
                NuiId(NuiCheck(JsonString("Checked"), JsonBool(TRUE)), "gallery_check"),
                150.0
            ),
            32.0
        )
    );
    jValues = JuiAppend(
        jValues,
        NuiHeight(
            NuiWidth(
                NuiId(
                    NuiSlider(JsonInt(5), JsonInt(0), JsonInt(10), JsonInt(1)),
                    "gallery_slider"
                ),
                150.0
            ),
            32.0
        )
    );
    jValues = JuiAppend(
        jValues,
        NuiHeight(
            NuiWidth(
                NuiId(
                    NuiSliderFloat(JsonFloat(0.5), JsonFloat(0.0), JsonFloat(1.0), JsonFloat(0.1)),
                    "gallery_slider_float"
                ),
                150.0
            ),
            32.0
        )
    );
    jValues = JuiAppend(
        jValues,
        NuiHeight(
            NuiWidth(NuiId(NuiProgress(JsonFloat(0.75)), "gallery_progress"), 150.0),
            26.0
        )
    );
    json jValueRow = NuiRow(jValues);
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jValueRow, 600.0, 32.0)
    );
    jRootChildren = JuiAppend(jRootChildren, JuiGap(6.0));

    json jTextEdit = NuiTextEdit(
        JsonString("Enter text"),
        JsonString("Initial value"),
        128,
        FALSE,
        TRUE
    );
    jTextEdit = NuiId(jTextEdit, "gallery_textedit");
    jTextEdit = NuiEnabled(jTextEdit, JsonBool(TRUE));
    jTextEdit = NuiVisible(jTextEdit, JsonBool(TRUE));
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jTextEdit, 620.0, 32.0)
    );
    jRootChildren = JuiAppend(jRootChildren, JuiGap(6.0));

    json jComboEntries = JsonArray();
    jComboEntries = JuiAppend(jComboEntries, NuiComboEntry("First", 1));
    jComboEntries = JuiAppend(jComboEntries, NuiComboEntry("Second", 2));
    json jCombo = NuiId(NuiCombo(jComboEntries, JsonInt(1)), "gallery_combo");
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jCombo, 320.0, 32.0)
    );
    jRootChildren = JuiAppend(jRootChildren, JuiGap(6.0));

    json jChoices = JuiArray3(
        JsonString("Alpha"),
        JsonString("Beta"),
        JsonString("Gamma")
    );
    json jColor = NuiHeight(
        NuiWidth(
            NuiId(NuiColorPicker(NuiColor(64, 128, 192, 255)), "gallery_color"),
            220.0
        ),
        180.0
    );
    json jChoiceRow = JsonArray();
    jChoiceRow = JuiAppend(
        jChoiceRow,
        NuiId(
            NuiHeight(
                NuiWidth(
                    NuiOptions(NUI_DIRECTION_HORIZONTAL, jChoices, JsonInt(0)),
                    200.0
                ),
                35.0
            ),
            "gallery_options"
        )
    );
    jChoiceRow = JuiAppend(
        jChoiceRow,
        NuiId(
            NuiHeight(
                NuiWidth(
                    NuiToggles(NUI_DIRECTION_HORIZONTAL, jChoices, JsonInt(1)),
                    240.0
                ),
                35.0
            ),
            "gallery_tabbar"
        )
    );
    json jChoicesRow = NuiRow(jChoiceRow);
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jChoicesRow, 560.0, 35.0)
    );
    jRootChildren = JuiAppend(jRootChildren, JuiGap(6.0));

    json jImage = NuiImage(
        JsonString("nui_test"),
        JsonInt(NUI_ASPECT_FIT),
        JsonInt(NUI_HALIGN_CENTER),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jImage = NuiImageRegion(jImage, NuiRect(0.0, 0.0, 64.0, 64.0));
    jImage = NuiId(jImage, "gallery_image");
    jImage = NuiHeight(jImage, 180.0);
    jImage = NuiWidth(jImage, 240.0);
    json jMediaRow = NuiRow(JuiArray2(jColor, jImage));
    jRootChildren = JuiAppend(
        jRootChildren,
        JuiCenteredRow(jMediaRow, 460.0, 180.0)
    );

    json jGallery = NuiCol(jRootChildren);

    return JuiWindowDefaults(
        JuiCenteredBox(jGallery, 680.0, 500.0),
        JsonString("Static Controls"),
        NuiRect(-1.0, -1.0, 760.0, 560.0)
    );
}

json BuildLayoutConstraints()
{
    json jLeftChildren = JsonArray();
    json jLeftLabel = NuiLabel(
        JsonString("Fixed pane"),
        JsonInt(NUI_HALIGN_LEFT),
        JsonInt(NUI_VALIGN_TOP)
    );
    jLeftLabel = NuiWidth(jLeftLabel, 180.0);
    jLeftLabel = NuiHeight(jLeftLabel, 48.0);
    jLeftLabel = NuiMargin(jLeftLabel, 6.0);
    jLeftLabel = NuiPadding(jLeftLabel, 8.0);
    jLeftChildren = JuiAppend(jLeftChildren, jLeftLabel);
    jLeftChildren = JuiAppend(jLeftChildren, NuiSpacer());
    json jLeft = NuiGroup(NuiCol(jLeftChildren), TRUE, NUI_SCROLLBARS_Y);
    jLeft = NuiId(jLeft, "fixed_scroll_group");
    jLeft = NuiWidth(jLeft, 220.0);

    json jPreview = NuiImage(
        JsonString("nui_test"),
        JsonInt(NUI_ASPECT_FIT),
        JsonInt(NUI_HALIGN_CENTER),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jPreview = NuiId(jPreview, "aspect_preview");
    jPreview = NuiAspect(jPreview, 1.7777778);
    jPreview = NuiPadding(jPreview, 12.0);
    json jRight = NuiGroup(jPreview, FALSE, NUI_SCROLLBARS_BOTH);
    jRight = NuiMargin(jRight, 10.0);
    jRight = NuiWidth(jRight, 400.0);

    json jBody = NuiRow(JuiArray2(jLeft, jRight));
    jBody = NuiId(jBody, "constraint_body");
    jBody = NuiHeight(jBody, 340.0);

    json jApply = NuiWidth(
        NuiId(NuiButton(JsonString("Apply")), "constraint_apply"),
        160.0
    );
    jApply = NuiHeight(jApply, 34.0);
    json jClose = NuiWidth(
        NuiId(NuiButton(JsonString("Close")), "constraint_close"),
        160.0
    );
    jClose = NuiHeight(jClose, 34.0);
    json jFooter = JuiCenteredRow(
        NuiRow(JuiArray2(jApply, jClose)),
        340.0,
        44.0
    );
    jFooter = NuiPadding(jFooter, 4.0);

    json jRoot = NuiCol(JuiArray3(jBody, JuiGap(8.0), jFooter));
    jRoot = NuiPadding(jRoot, 7.0);

    return NuiWindow(
        JuiCenteredBox(jRoot, 680.0, 430.0),
        JsonString("Layout Constraints"),
        NuiRect(-1.0, -1.0, 720.0, 480.0),
        JsonBool(TRUE),
        JsonBool(FALSE),
        JsonBool(TRUE),
        JsonBool(FALSE),
        JsonBool(TRUE),
        JsonBool(TRUE),
        NuiRect(320.0, 240.0, 1280.0, 960.0),
        NuiRect(16.0, 16.0, 16.0, 16.0),
        JsonString("(default)")
    );
}

json BuildBindDriven()
{
    json jChildren = JsonArray();

    json jName = NuiLabel(
        NuiBind("character_name", 0, 0, NUI_TEXT_FLAG_UPPERCASE),
        JsonInt(NUI_HALIGN_LEFT),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jName = NuiId(jName, "bound_name");
    jName = NuiStyleForegroundColor(jName, NuiBind("name_color"));
    jName = NuiTooltip(jName, NuiBind("name_tooltip"));
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jName, 500.0, 28.0));
    jChildren = JuiAppend(jChildren, JuiGap(6.0));

    json jBooleanRow = JsonArray();
    jBooleanRow = JuiAppend(
        jBooleanRow,
            NuiHeight(
                NuiWidth(
                    NuiId(NuiCheck(JsonString("Enabled"), NuiBind("enabled_value")), "bound_check"),
                    140.0
                ),
                32.0
            )
    );
    json jAction = NuiId(NuiButton(JsonString("Bound action")), "bound_action");
    jAction = NuiEnabled(jAction, NuiBind("action_enabled"));
    jAction = NuiVisible(jAction, NuiBind("action_visible"));
    jAction = NuiEncouraged(jAction, NuiBind("action_encouraged"));
    jAction = NuiDisabledTooltip(jAction, NuiBind("action_disabled_tooltip"));
    jAction = NuiWidth(jAction, 200.0);
    jAction = NuiHeight(jAction, 34.0);
    jBooleanRow = JuiAppend(jBooleanRow, jAction);
    json jBooleanControls = NuiRow(jBooleanRow);
    jChildren = JuiAppend(
        jChildren,
        JuiCenteredRow(jBooleanControls, 360.0, 34.0)
    );
    jChildren = JuiAppend(jChildren, JuiGap(6.0));

    json jNumbers = JsonArray();
    jNumbers = JuiAppend(
        jNumbers,
        NuiHeight(
            NuiWidth(
                NuiId(
                    NuiSlider(
                        NuiBind("integer_value", NUI_NUMBER_FLAG_HEX),
                        NuiBind("integer_min"),
                        NuiBind("integer_max"),
                        NuiBind("integer_step")
                    ),
                    "bound_integer"
                ),
                160.0
            ),
            32.0
        )
    );
    jNumbers = JuiAppend(
        jNumbers,
        NuiHeight(
            NuiWidth(
                NuiId(
                    NuiSliderFloat(
                        NuiBind("float_value", 0, 3),
                        NuiBind("float_min"),
                        NuiBind("float_max"),
                        NuiBind("float_step", 0, 2)
                    ),
                    "bound_float"
                ),
                160.0
            ),
            32.0
        )
    );
    jNumbers = JuiAppend(
        jNumbers,
        NuiHeight(
            NuiWidth(
                NuiId(NuiProgress(NuiBind("progress_value", 0, 2)), "bound_progress"),
                160.0
            ),
            26.0
        )
    );
    json jNumberControls = NuiRow(jNumbers);
    jChildren = JuiAppend(
        jChildren,
        JuiCenteredRow(jNumberControls, 480.0, 32.0)
    );
    jChildren = JuiAppend(jChildren, JuiGap(6.0));

    json jEdit = NuiTextEdit(
        NuiBind("edit_placeholder"),
        NuiBind("edit_value", 0, 0, NUI_TEXT_FLAG_LOWERCASE),
        256,
        TRUE,
        TRUE
    );
    jEdit = NuiId(jEdit, "bound_textedit");
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jEdit, 500.0, 32.0));
    jChildren = JuiAppend(jChildren, JuiGap(6.0));

    json jImage = NuiImage(
        NuiBind("image_resref"),
        NuiBind("image_aspect"),
        NuiBind("image_halign"),
        NuiBind("image_valign")
    );
    jImage = NuiImageRegion(jImage, NuiBind("image_region"));
    jImage = NuiId(jImage, "bound_image");
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jImage, 180.0, 80.0));
    jChildren = JuiAppend(jChildren, JuiGap(6.0));
    json jBoundImageButton = NuiId(
        NuiButtonImage(NuiBind("button_image_resref")),
        "bound_image_button"
    );
    jBoundImageButton = NuiHeight(jBoundImageButton, 48.0);
    jChildren = JuiAppend(
        jChildren,
        JuiCenteredRow(jBoundImageButton, 180.0, 48.0)
    );

    return NuiWindow(
        JuiCenteredBox(NuiCol(jChildren), 540.0, 340.0),
        NuiBind("window_title"),
        NuiBind("window_geometry"),
        NuiBind("window_resizable"),
        NuiBind("window_collapsed"),
        NuiBind("window_closable"),
        NuiBind("window_transparent"),
        NuiBind("window_border"),
        NuiBind("window_accepts_input"),
        NuiBind("window_size_constraint"),
        NuiBind("window_edge_constraint"),
        NuiBind("window_font")
    );
}

json BuildListsCollections()
{
    json jTemplate = JsonArray();
    json jNameCell = NuiLabel(
        NuiBind("row_name"),
        JsonInt(NUI_HALIGN_LEFT),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jNameCell = NuiId(jNameCell, "row_name_cell");
    jNameCell = NuiHeight(jNameCell, 28.0);
    jTemplate = JuiAppend(jTemplate, NuiListTemplateCell(jNameCell, 220.0, TRUE));
    json jValueCell = NuiLabel(
        NuiBind("row_value", 0, 2),
        JsonInt(NUI_HALIGN_RIGHT),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jValueCell = NuiId(jValueCell, "row_value_cell");
    jValueCell = NuiHeight(jValueCell, 28.0);
    jTemplate = JuiAppend(jTemplate, NuiListTemplateCell(jValueCell, 90.0, FALSE));
    json jSelectCell = NuiId(
        NuiButtonSelect(JsonString("Choose"), NuiBind("row_selected")),
        "row_select_cell"
    );
    jSelectCell = NuiHeight(jSelectCell, 28.0);
    jTemplate = JuiAppend(jTemplate, NuiListTemplateCell(jSelectCell, 80.0, FALSE));

    json jList = NuiList(
        jTemplate,
        NuiBind("row_count"),
        28.0,
        TRUE,
        NUI_SCROLLBARS_Y
    );
    jList = NuiId(jList, "collection_list");
    jList = NuiHeight(jList, 240.0);

    json jComboEntries = JsonArray();
    jComboEntries = JuiAppend(jComboEntries, NuiComboEntry("One", 1));
    jComboEntries = JuiAppend(jComboEntries, NuiComboEntry("Two", 2));
    jComboEntries = JuiAppend(jComboEntries, NuiComboEntry("Three", 3));
    json jCombo = NuiId(
        NuiCombo(jComboEntries, NuiBind("combo_selected")),
        "collection_combo"
    );
    jCombo = NuiHeight(jCombo, 32.0);

    json jOptions = JuiArray4(
        JsonString("North"),
        JsonString("East"),
        JsonString("South"),
        JsonString("West")
    );
    json jOptionControl = NuiId(
        NuiOptions(NUI_DIRECTION_VERTICAL, jOptions, NuiBind("option_selected")),
        "collection_options"
    );
    // The current-build three-option sample is 94px tall. Four entries need
    // one additional row while preserving the same roughly 31px option row.
    jOptionControl = NuiHeight(jOptionControl, 126.0);
    json jTabs = NuiId(
        NuiToggles(
            NUI_DIRECTION_HORIZONTAL,
            JuiArray3(JsonString("General"), JsonString("Details"), JsonString("Notes")),
            NuiBind("tab_selected")
        ),
        "collection_tabs"
    );
    jTabs = NuiHeight(jTabs, 35.0);

    json jChildren = JsonArray();
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jTabs, 520.0, 35.0));
    jChildren = JuiAppend(jChildren, JuiGap(8.0));
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jList, 520.0, 240.0));
    jChildren = JuiAppend(jChildren, JuiGap(8.0));
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jCombo, 260.0, 32.0));
    jChildren = JuiAppend(jChildren, JuiGap(8.0));
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jOptionControl, 320.0, 126.0));
    json jRoot = JuiCenteredBox(NuiCol(jChildren), 560.0, 480.0);
    return JuiWindowDefaults(
        jRoot,
        JsonString("Lists and Collections"),
        NuiRect(-1.0, -1.0, 620.0, 560.0)
    );
}

json BuildResourcesLocalization()
{
    json jChildren = JsonArray();

    json jLocalized = NuiLabel(
        NuiStrRef(1),
        JsonInt(NUI_HALIGN_LEFT),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jLocalized = NuiId(jLocalized, "localized_label");
    jLocalized = NuiTooltip(jLocalized, NuiStrRef(2));
    jLocalized = NuiDisabledTooltip(jLocalized, NuiStrRef(3));
    jLocalized = NuiStyleFont(jLocalized, JsonString("(monospace)"));
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jLocalized, 460.0, 30.0));
    jChildren = JuiAppend(jChildren, JuiGap(8.0));

    json jImage = NuiImage(
        JsonString("nui_test"),
        JsonInt(NUI_ASPECT_EXACTSCALED),
        JsonInt(NUI_HALIGN_CENTER),
        JsonInt(NUI_VALIGN_MIDDLE)
    );
    jImage = NuiImageRegion(jImage, NuiRect(16.0, 8.0, 96.0, 48.0));
    jImage = NuiId(jImage, "localized_image");
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jImage, 240.0, 100.0));
    jChildren = JuiAppend(jChildren, JuiGap(8.0));

    json jButtons = JsonArray();
    json jImageButton = NuiButtonImage(JsonString("nui_test"));
    jImageButton = NuiId(jImageButton, "resource_image_button");
    jImageButton = NuiTooltip(jImageButton, NuiStrRef(4));
    jImageButton = NuiWidth(jImageButton, 180.0);
    jImageButton = NuiHeight(jImageButton, 48.0);
    jButtons = JuiAppend(jButtons, jImageButton);
    json jMissingButton = NuiButtonImage(JsonString("jui_missing_image"));
    jMissingButton = NuiId(jMissingButton, "missing_image_button");
    jMissingButton = NuiTooltip(jMissingButton, JsonString("Intentionally unresolved resource"));
    jMissingButton = NuiWidth(jMissingButton, 180.0);
    jMissingButton = NuiHeight(jMissingButton, 48.0);
    jButtons = JuiAppend(jButtons, jMissingButton);
    json jResourceButtons = NuiRow(jButtons);
    jChildren = JuiAppend(
        jChildren,
        JuiCenteredRow(jResourceButtons, 380.0, 48.0)
    );
    jChildren = JuiAppend(jChildren, JuiGap(8.0));

    json jText = NuiText(NuiStrRef(5), TRUE, NUI_SCROLLBARS_AUTO);
    jText = NuiId(jText, "localized_text");
    jText = NuiStyleFont(jText, JsonString("(monospace)"));
    jChildren = JuiAppend(jChildren, JuiCenteredRow(jText, 460.0, 70.0));

    return NuiWindow(
        JuiCenteredBox(NuiCol(jChildren), 500.0, 320.0),
        NuiStrRef(0),
        NuiRect(-1.0, -1.0, 560.0, 420.0),
        JsonBool(TRUE),
        JsonBool(FALSE),
        JsonBool(TRUE),
        JsonBool(FALSE),
        JsonBool(TRUE),
        JsonBool(TRUE),
        JsonNull(),
        JsonNull(),
        JsonString("(monospace)")
    );
}

json BuildChartDrawList()
{
    json jLineData = JuiArray4(
        JsonFloat(1.0),
        JsonFloat(2.5),
        JsonFloat(1.75),
        JsonFloat(4.0)
    );
    json jColumnData = JuiArray4(
        JsonFloat(3.0),
        JsonFloat(1.0),
        JsonFloat(2.0),
        JsonFloat(3.5)
    );
    json jSlots = JuiArray2(
        NuiChartSlot(
            NUI_CHART_TYPE_LINES,
            JsonString("Line series"),
            NuiColor(80, 180, 255, 255),
            jLineData
        ),
        NuiChartSlot(
            NUI_CHART_TYPE_COLUMN,
            JsonString("Column series"),
            NuiColor(255, 160, 80, 255),
            jColumnData
        )
    );
    json jChart = NuiId(NuiChart(jSlots), "sample_chart");
    jChart = NuiHeight(jChart, 180.0);

    json jPoints = JuiArray6(
        JsonFloat(10.0),
        JsonFloat(10.0),
        JsonFloat(80.0),
        JsonFloat(30.0),
        JsonFloat(150.0),
        JsonFloat(15.0)
    );
    json jDrawItems = JsonArray();
    jDrawItems = JuiAppend(
        jDrawItems,
        NuiDrawListPolyLine(
            JsonBool(TRUE),
            NuiColor(255, 255, 255, 255),
            JsonBool(FALSE),
            JsonFloat(2.0),
            jPoints,
            NUI_DRAW_LIST_ITEM_ORDER_BEFORE,
            NUI_DRAW_LIST_ITEM_RENDER_ALWAYS,
            TRUE
        )
    );
    jDrawItems = JuiAppend(
        jDrawItems,
        NuiDrawListCurve(
            JsonBool(TRUE),
            NuiColor(255, 96, 96, 255),
            JsonFloat(3.0),
            NuiVec(20.0, 60.0),
            NuiVec(180.0, 60.0),
            NuiVec(70.0, 10.0),
            NuiVec(130.0, 110.0),
            NUI_DRAW_LIST_ITEM_ORDER_AFTER,
            NUI_DRAW_LIST_ITEM_RENDER_MOUSE_HOVER
        )
    );
    jDrawItems = JuiAppend(
        jDrawItems,
        NuiDrawListCircle(
            JsonBool(TRUE),
            NuiColor(96, 255, 128, 255),
            JsonBool(TRUE),
            JsonFloat(1.5),
            NuiRect(20.0, 120.0, 48.0, 48.0),
            NUI_DRAW_LIST_ITEM_ORDER_AFTER,
            NUI_DRAW_LIST_ITEM_RENDER_MOUSE_LEFT
        )
    );
    jDrawItems = JuiAppend(
        jDrawItems,
        NuiDrawListArc(
            JsonBool(TRUE),
            NuiColor(255, 220, 64, 255),
            JsonBool(FALSE),
            JsonFloat(2.0),
            NuiVec(110.0, 145.0),
            JsonFloat(24.0),
            JsonFloat(0.0),
            JsonFloat(3.14159),
            NUI_DRAW_LIST_ITEM_ORDER_AFTER,
            NUI_DRAW_LIST_ITEM_RENDER_MOUSE_RIGHT
        )
    );
    jDrawItems = JuiAppend(
        jDrawItems,
        NuiDrawListText(
            JsonBool(TRUE),
            NuiColor(255, 255, 255, 255),
            NuiRect(10.0, 180.0, 180.0, 30.0),
            JsonString("Draw-list text"),
            NUI_DRAW_LIST_ITEM_ORDER_AFTER,
            NUI_DRAW_LIST_ITEM_RENDER_MOUSE_MIDDLE,
            FALSE,
            JsonString("(default)")
        )
    );
    json jDrawImage = NuiDrawListImage(
        JsonBool(TRUE),
        JsonString("nui_test"),
        NuiRect(210.0, 10.0, 96.0, 64.0),
        JsonInt(NUI_ASPECT_FIT),
        JsonInt(NUI_HALIGN_CENTER),
        JsonInt(NUI_VALIGN_MIDDLE),
        NUI_DRAW_LIST_ITEM_ORDER_AFTER,
        NUI_DRAW_LIST_ITEM_RENDER_ALWAYS
    );
    jDrawImage = NuiDrawListImageRegion(jDrawImage, NuiRect(0.0, 0.0, 64.0, 64.0));
    jDrawItems = JuiAppend(jDrawItems, jDrawImage);
    jDrawItems = JuiAppend(
        jDrawItems,
        NuiDrawListLine(
            JsonBool(TRUE),
            NuiColor(128, 192, 255, 255),
            JsonFloat(2.0),
            NuiVec(210.0, 100.0),
            NuiVec(310.0, 140.0),
            NUI_DRAW_LIST_ITEM_ORDER_BEFORE,
            NUI_DRAW_LIST_ITEM_RENDER_ALWAYS
        )
    );
    jDrawItems = JuiAppend(
        jDrawItems,
        NuiDrawListRect(
            JsonBool(TRUE),
            NuiColor(192, 96, 255, 255),
            JsonBool(TRUE),
            JsonFloat(2.0),
            NuiRect(210.0, 160.0, 100.0, 50.0),
            NUI_DRAW_LIST_ITEM_ORDER_AFTER,
            NUI_DRAW_LIST_ITEM_RENDER_ALWAYS
        )
    );

    json jCanvas = NuiDrawList(
        NuiSpacer(),
        JsonBool(TRUE),
        jDrawItems
    );
    jCanvas = NuiId(jCanvas, "sample_draw_list");
    jCanvas = NuiWidth(jCanvas, 340.0);
    jCanvas = NuiHeight(jCanvas, 240.0);

    json jVisuals = JsonArray();
    jVisuals = JuiAppend(jVisuals, JuiCenteredRow(jChart, 420.0, 180.0));
    jVisuals = JuiAppend(jVisuals, JuiGap(10.0));
    jVisuals = JuiAppend(jVisuals, JuiCenteredRow(jCanvas, 340.0, 240.0));

    return JuiWindowDefaults(
        JuiCenteredBox(NuiCol(jVisuals), 460.0, 450.0),
        JsonString("Chart and Draw List"),
        NuiRect(-1.0, -1.0, 520.0, 520.0)
    );
}

void EmitFixture(string sName, json jWindow)
{
    string sPayload = JsonDump(jWindow, -1);
    int nLength = GetStringLength(sPayload);
    int nChunkCount = (nLength + JUI_FIXTURE_CHUNK_SIZE - 1) / JUI_FIXTURE_CHUNK_SIZE;
    int nChunk = 0;
    while (nChunk < nChunkCount)
    {
        string sPart = GetSubString(
            sPayload,
            nChunk * JUI_FIXTURE_CHUNK_SIZE,
            JUI_FIXTURE_CHUNK_SIZE
        );
        WriteTimestampedLogEntry(
            JUI_FIXTURE_MARKER
            + sName + "|"
            + IntToString(nChunk) + "|"
            + IntToString(nChunkCount) + "|"
            + sPart
        );
        nChunk++;
    }
}

void main()
{
    EmitFixture("01_minimal_window", BuildMinimalWindow());
    EmitFixture("02_static_controls", BuildStaticControls());
    EmitFixture("03_layout_constraints", BuildLayoutConstraints());
    EmitFixture("04_bind_driven", BuildBindDriven());
    EmitFixture("05_lists_collections", BuildListsCollections());
    EmitFixture("06_resources_localization", BuildResourcesLocalization());
    EmitFixture("07_chart_drawlist", BuildChartDrawList());
    PrintString("NWNRS_TEST_EVENT_V1|jui-fixtures|1|complete");
}
