/*
 * Simple Git Desktop: README.md, patch 60.
 *
 * What the objects of a new pack name and the pack does not hold.
 */
#ifndef INCLUDE_pack_outside_h__
#define INCLUDE_pack_outside_h__

#include "common.h"

#include "git2/odb.h"
#include "git2/oid.h"
#include "pack.h"

/* A pack begins. Until `end` nothing is known of it. */
void git_pack_outside__begin(git_pack_outside *outside);

/* The pack is in its place, under this name. */
int git_pack_outside__end(git_pack_outside *outside, const char *name);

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
