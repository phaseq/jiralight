#include <stdint.h>

typedef struct JiraClient JiraClient;

JiraClient *jira_session_new(const char *settings, char **error);
char *jira_session_call(const JiraClient *client, const char *command, const char *data);
void jira_session_free(JiraClient *client);
void jira_string_free(char *text);
