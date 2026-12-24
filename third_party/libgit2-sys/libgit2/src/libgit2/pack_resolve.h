/*
 * Simple Git Desktop: README.md, patch 26.
 *
 * Unpacks the deltas of a new pack, each once, on several threads.
 */
#ifndef INCLUDE_pack_resolve_h__
#define INCLUDE_pack_resolve_h__

#include "common.h"

#include "array.h"
#include "pack.h"

extern size_t git_pack_resolve__count;

typedef struct git_pack_resolve git_pack_resolve;

/* An object that is no delta. */
typedef struct {
	off64_t at;
	const git_oid *id;
} git_pack_resolve_root;

/* An object that was a delta. */
typedef struct {
	size_t delta; /* its place in the list */
	off64_t at;
	git_oid id;
	uint32_t crc; /* of its bytes in the pack */
	git_object_t type;
	const char *data;
	size_t len;
	const char *base; /* what it was a delta to */
	size_t base_len;
	void *seen; /* for `see` and `save`: one for each thread */
} git_pack_resolved;

typedef struct {
	struct git_pack_file *pack;
	git_oid_t oid_type;
	unsigned int threads; /* at most; 1 for none beside the caller's */
	size_t keep_most; /* bytes of bases that each thread keeps */

	/* Looks at an object; on several threads at once. */
	int (*see)(git_pack_resolved *object, void *payload);
	/* Notes it, one at a time. 1: it cannot be noted. */
	int (*save)(const git_pack_resolved *object, void *payload);
	/* Forgets what `see` has made for a thread. */
	void (*forget)(void *seen);
	/* `shown` copies the numbers, `progress` shows them: on the caller's thread. */
	void (*shown)(void *payload);
	int (*progress)(void *payload);
	void *payload;
} git_pack_resolve_options;

/*
 * `starts`: where each object of the pack begins, `deltas`: where each delta
 * does; both in order. `end`: where the last object ends. The lists have to
 * live as long as the result. 1: this pack is not for us.
 */
int git_pack_resolve_new(
	git_pack_resolve **out,
	const git_pack_resolve_options *options,
	const off64_t *starts, size_t starts_len,
	const off64_t *deltas, size_t deltas_len,
	off64_t end);

/*
 * Unpacks what hangs on these. 0: all that can be, 1: something could not be
 * unpacked or noted, and the caller has to look at what is left.
 */
int git_pack_resolve_run(
	git_pack_resolve *resolve,
	const git_pack_resolve_root *roots,
	size_t roots_len,
	off64_t end);

void git_pack_resolve_free(git_pack_resolve *resolve);

#endif
