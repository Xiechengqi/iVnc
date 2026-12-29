// GTK 3 editor for key_repeat_smoke.mjs. Use the same event fields as the web editors.
#include <gtk/gtk.h>

static GString *events;
static GtkTextBuffer *text;

static gboolean snapshot(gpointer data) {
    char *json = g_strdup_printf("{\"events\":[%s],\"length\":%d}",
        events->str, gtk_text_buffer_get_char_count(text));
    g_file_set_contents(g_getenv("KEY_REPEAT_STATE"), json, -1, NULL);
    g_free(json);
    return G_SOURCE_REMOVE;
}

static gboolean key(GtkWidget *widget, GdkEventKey *event, gpointer data) {
    const char *codes[] = {
        [22] = "Backspace", [25] = "KeyW", [38] = "KeyA", [50] = "ShiftLeft",
        [111] = "ArrowUp", [113] = "ArrowLeft", [114] = "ArrowRight",
        [116] = "ArrowDown", [117] = "PageDown"
    };
    guint code = event->hardware_keycode;
    g_string_append_printf(events, "%s[\"%s\",\"%s\",%s,null,%" G_GINT64_FORMAT "]",
        events->len ? "," : "", event->type == GDK_KEY_PRESS ? "keydown" : "keyup",
        code < G_N_ELEMENTS(codes) && codes[code] ? codes[code] : "unknown",
        event->state & GDK_SHIFT_MASK ? "true" : "false", g_get_real_time() / 1000);
    g_idle_add(snapshot, NULL); // Read the buffer after GtkTextView has applied the edit.
    return FALSE;
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "GTK key repeat");
    gtk_window_set_default_size(GTK_WINDOW(window), 1280, 720);
    GtkWidget *scroll = gtk_scrolled_window_new(NULL, NULL);
    GtkWidget *editor = gtk_text_view_new();
    text = gtk_text_view_get_buffer(GTK_TEXT_VIEW(editor));
    GString *initial = g_string_new(NULL);
    for (int n = 0; n < 500; n++)
        g_string_append(initial, "The quick brown fox jumps over the lazy dog.\n");
    gtk_text_buffer_set_text(text, initial->str, -1);
    g_string_free(initial, TRUE);
    events = g_string_new(NULL);
    gtk_container_add(GTK_CONTAINER(scroll), editor);
    gtk_container_add(GTK_CONTAINER(window), scroll);
    g_signal_connect(editor, "key-press-event", G_CALLBACK(key), NULL);
    g_signal_connect(editor, "key-release-event", G_CALLBACK(key), NULL);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(editor);
    snapshot(NULL);
    gtk_main();
    return 0;
}
