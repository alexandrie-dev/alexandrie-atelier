#include <gtk/gtk.h>
#include <stdio.h>

enum { HTML, PNG };

static void provide(GtkClipboard *clipboard, GtkSelectionData *selection,
                    guint format, gpointer fixture)
{
    (void)clipboard;
    static const guchar html[] = "<img alt=\"\">";
    gsize length = sizeof(html) - 1;
    const guchar *bytes = html;
    if (format == PNG)
        bytes = g_bytes_get_data(fixture, &length);
    gtk_selection_data_set(selection, gtk_selection_data_get_target(selection),
                           8, bytes, (gint)length);
}

static void provide_text(GtkClipboard *clipboard, GtkSelectionData *selection,
                         guint format, gpointer fixture)
{
    (void)clipboard;
    (void)format;
    static gboolean reported = FALSE;
    if (gtk_selection_data_set_text(selection, fixture, -1) && !reported) {
        puts("clipboard-text-read");
        fflush(stdout);
        reported = TRUE;
    }
}

int main(int argc, char **argv)
{
    gtk_init(&argc, &argv);
    GtkClipboard *clipboard = gtk_clipboard_get(GDK_SELECTION_CLIPBOARD);
    if (argc == 2 && g_str_equal(argv[1], "--read-text")) {
        gchar *text = gtk_clipboard_wait_for_text(clipboard);
        if (text == NULL)
            return 3;
        fputs(text, stdout);
        g_free(text);
        return 0;
    } else if (argc == 3 && (g_str_equal(argv[1], "--observed-text") ||
                              g_str_equal(argv[1], "--observed-text-file"))) {
        gchar *source = argv[2];
        if (g_str_equal(argv[1], "--observed-text-file") &&
            !g_file_get_contents(argv[2], &source, NULL, NULL))
            return 1;

        GtkTargetList *list = gtk_target_list_new(NULL, 0);
        gtk_target_list_add_text_targets(list, 0);
        gint count;
        GtkTargetEntry *formats = gtk_target_table_new_from_list(list, &count);
        gboolean assigned = gtk_clipboard_set_with_data(
            clipboard, formats, count, provide_text, NULL, source);
        gtk_target_table_free(formats, count);
        gtk_target_list_unref(list);
        if (!assigned)
            return 2;
    } else if (argc == 3 && g_str_equal(argv[1], "--text")) {
        gtk_clipboard_set_text(clipboard, argv[2], -1);
    } else {
        gchar *png;
        gsize size;
        if (argc != 2 || !g_file_get_contents(argv[1], &png, &size, NULL))
            return 1;

        GtkTargetEntry formats[] = {{"text/html", 0, HTML}, {"image/png", 0, PNG}};
        GBytes *fixture = g_bytes_new_take(png, size);
        if (!gtk_clipboard_set_with_data(clipboard, formats, G_N_ELEMENTS(formats),
                                        provide, NULL, fixture))
            return 2;
    }

    puts("clipboard-ready");
    fflush(stdout);
    gtk_main();
    return 0;
}
