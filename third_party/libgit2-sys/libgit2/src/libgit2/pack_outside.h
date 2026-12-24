/*
 * Simple Git Desktop: README.md, patch 60.
 *
 * What the objects of a new pack name and the pack does not hold.
 */
#ifndef INCLUDE_pack_outside_h__
#define INCLUDE_pack_outside_h__

#include "common.h"

#include "array.h"

#include "git2/odb.h"
#include "git2/oid.h"
#include "pack.h"

/* A pack begins. Until `end` nothing is known of it. */
void git_pack_outside__begin(git_pack_outside *outside);

/* The pack is in its place, under this name. */
int git_pack_outside__end(git_pack_outside *outside, const char *name);

struct git_pack_outside_name {
	git_oid id;
	unsigned char kind; /* GIT_PACK_OUTSIDE_... */
};

/* What an object names; it can be read while other threads read others. */
typedef struct {
	git_array_t(struct git_pack_outside_name) names;
	unsigned int unsure :1;
} git_pack_outside_names;

/*
 * `base`: another object of the same type that was noted already, or NULL.
 * What it names as well is left out.
 */
int git_pack_outside__read(
	git_pack_outside_names *names,
	git_oid_t oid_type,
	git_object_t type,
	const char *data,
	size_t len,
	const char *base,
	size_t base_len);

int git_pack_outside__note(
	git_pack_outside *outside,
	git_pack_oidmap *here,
	const git_oid *id,
	git_object_t type,
	const git_pack_outside_names *names);

/*
 * An object of the pack: first that it is there, then what it names. `here`
 * has the objects of this pack that were met so far, this one included. The
 * content of a blob is not needed (NULL).
 */
int git_pack_outside__object(
	git_pack_outside *outside,
	git_pack_oidmap *here,
	const git_oid *id,
	git_object_t type,
	const char *data,
	size_t len);

#endif
