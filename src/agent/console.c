// Loaded only in the agent WebContext. Keep a bounded log in the web process
// so a noisy page cannot flood the browser's main loop with IPC.
#include <webkit/webkit-web-process-extension.h>

static void record(WebKitWebPage *page, WebKitConsoleMessage *message, GQueue *log) {
    const char *level;
    switch (webkit_console_message_get_level(message)) {
    case WEBKIT_CONSOLE_MESSAGE_LEVEL_ERROR: level = "error"; break;
    case WEBKIT_CONSOLE_MESSAGE_LEVEL_WARNING: level = "warn"; break;
    case WEBKIT_CONSOLE_MESSAGE_LEVEL_INFO: level = "info"; break;
    case WEBKIT_CONSOLE_MESSAGE_LEVEL_DEBUG: level = "debug"; break;
    default: level = "log";
    }
    const char *text = webkit_console_message_get_text(message);
    if (!text) return;
    g_autofree char *line = g_strdup_printf("%s: %.1000s", level, text);
    if (log->length >= 80) g_free(g_queue_pop_head(log));
    g_queue_push_tail(log, g_utf8_make_valid(line, -1));
}

static gboolean read_log(WebKitWebPage *page, WebKitUserMessage *message, GQueue *log) {
    if (g_strcmp0(webkit_user_message_get_name(message), "r3d.console")) return FALSE;
    GVariantBuilder lines;
    g_variant_builder_init(&lines, G_VARIANT_TYPE("as"));
    for (GList *item = log->head; item; item = item->next)
        g_variant_builder_add(&lines, "s", (const char *)item->data);
    webkit_user_message_send_reply(message, webkit_user_message_new("r3d.console", g_variant_builder_end(&lines)));
    return TRUE;
}

static void free_log(gpointer log) {
    g_queue_free_full(log, g_free);
}

static void created(WebKitWebProcessExtension *extension, WebKitWebPage *page, gpointer data) {
    GQueue *log = g_queue_new();
    g_object_set_data_full(G_OBJECT(page), "r3d.console", log, free_log);
    g_signal_connect(page, "console-message-sent", G_CALLBACK(record), log);
    g_signal_connect(page, "user-message-received", G_CALLBACK(read_log), log);
}

G_MODULE_EXPORT void webkit_web_process_extension_initialize(WebKitWebProcessExtension *extension) {
    g_signal_connect(extension, "page-created", G_CALLBACK(created), NULL);
}
