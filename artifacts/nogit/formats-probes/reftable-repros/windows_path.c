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
	git_reference *ref = NULL;
	git_oid id;

	git_libgit2_init();
	/* "bücher", in UTF-8 as libgit2 expects it */
	report("open", git_repository_open(&repo, "b\xc3\xbc" "cher"));
	report("look up HEAD", git_reference_name_to_id(&id, repo, "HEAD"));
	report("write a blob", git_blob_create_from_buffer(&id, repo, "x", 1));
	report("create the tag", git_reference_create(&ref, repo, "refs/tags/one", &id, 0, NULL));

	git_reference_free(ref);
	git_repository_free(repo);
	git_libgit2_shutdown();
	return 0;
}
