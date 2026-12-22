#include <git2.h>
#include <stdio.h>

static void report(const char *what, int error)
{
	const git_error *e = git_error_last();
	printf("%s: %d%s%s\n", what, error, error < 0 ? " " : "", error < 0 && e ? e->message : "");
}

int main(void)
{
	git_repository *repo = NULL;
	git_reflog *log = NULL;
	git_signature *who = NULL;
	git_oid id;

	git_libgit2_init();
	report("open", git_repository_open(&repo, "repo"));
	report("look up topic", git_reference_name_to_id(&id, repo, "refs/heads/topic"));
	report("signature", git_signature_now(&who, "Ada Example", "ada@example.com"));
	report("read the log", git_reflog_read(&log, repo, "refs/heads/topic"));
	report("append", git_reflog_append(log, &id, who, "appended"));
	report("write the log", git_reflog_write(log));

	git_signature_free(who);
	git_reflog_free(log);
	git_repository_free(repo);
	git_libgit2_shutdown();
	return 0;
}
