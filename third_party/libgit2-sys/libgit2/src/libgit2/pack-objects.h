/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#ifndef INCLUDE_pack_objects_h__
#define INCLUDE_pack_objects_h__

#include "common.h"

#include "str.h"
#include "hash.h"
#include "zstream.h"
#include "pool.h"
#include "indexer.h"
#include "hashmap_oid.h"

#include "git2/oid.h"
#include "git2/pack.h"

#define GIT_PACK_WINDOW 10 /* number of objects to possibly delta against */
#define GIT_PACK_DEPTH 50 /* max delta depth */
#define GIT_PACK_DELTA_CACHE_SIZE (256 * 1024 * 1024)
#define GIT_PACK_DELTA_CACHE_LIMIT 1000
#define GIT_PACK_BIG_FILE_THRESHOLD (512 * 1024 * 1024)

typedef struct git_pobject {
	git_oid id;
	git_object_t type;
	off64_t offset;

	size_t size;

	unsigned int hash; /* name hint hash */

	struct git_pobject *delta; /* delta base object */
	struct git_pobject *delta_child; /* deltified objects who bases me */
	struct git_pobject *delta_sibling; /* other deltified objects
					    * who uses the same base as
					    * me */

	void *delta_data;
	size_t delta_size;
	size_t z_delta_size;

	/*
	 * Simple Git Desktop: where a pack has it (README.md, patch 31): the
	 * whole entry, its compressed bytes (`pack_data`) and its CRC-32. With
	 * `copy` it goes out as it stands there, `delta` being its base there.
	 * `remade`: it can't, for its base there doesn't go (patch 83).
	 */
	struct git_pack_file *pack;
	off64_t pack_offset, pack_data, pack_end;
	uint32_t pack_crc;

	unsigned int copy:1,
	             remade:1,
	             written:1,
	             recursing:1,
	             tagged:1,
	             filled:1;
} git_pobject;

typedef struct walk_object walk_object;

GIT_HASHMAP_OID_STRUCT(git_packbuilder_pobjectmap, git_pobject *);
GIT_HASHMAP_OID_STRUCT(git_packbuilder_walk_objectmap, walk_object *);

struct git_packbuilder {
	git_repository *repo; /* associated repository */
	git_odb *odb; /* associated object database */

	git_oid_t oid_type;

	git_hash_ctx ctx;
	git_zstream zstream;

	uint32_t nr_objects,
		nr_deltified,
		nr_written,
		nr_remaining;

	size_t nr_alloc;

	git_pobject *object_list;

	git_packbuilder_pobjectmap object_ix;
	git_packbuilder_walk_objectmap walk_objects;
	git_pool object_pool;

	git_vector packs; /* Simple Git Desktop: those that entries are copied from */
	git_vector chain; /* Simple Git Desktop: what is being written: an object, its base, its base's base... */

#ifndef GIT_DEPRECATE_HARD
	git_oid pack_oid; /* hash of written pack */
#endif
	char *pack_name; /* name of written pack */

	/* synchronization objects */
	git_mutex cache_mutex;
	git_mutex progress_mutex;
	git_cond progress_cond;

	/* configs */
	size_t delta_cache_size;
	size_t max_delta_cache_size;
	size_t cache_max_small_delta_size;
	size_t big_file_threshold;
	size_t window_memory_limit;
	size_t window_size;

	unsigned int nr_threads; /* nr of threads to use */
	bool list_unchecked; /* Simple Git Desktop: README.md, patch 98 */
	bool list_any_copy; /* Simple Git Desktop: the same patch; a damaged object is looked for elsewhere, or named */

	/* Simple Git Desktop */
	int config_threads; /* pack.threads, or -1 */
	size_t depth; /* pack.depth */
	int compression; /* pack.compression, or core.compression */
	git_atomic32 stopped; /* for the threads: cancelled, or another one failed */
	uint64_t last_look; /* when the thread that waits for them was woken to look for a cancel */

	git_packbuilder_progress progress_cb;
	void *payload;

	/* the time progress was last reported, in millisecond ticks */
	uint64_t last_progress_report_time;

	bool done;

	/* A non-zero error code in failure causes all threads to shut themselves
	   down. Some functions will return this error code.  */
	volatile int failure;
};

int git_packbuilder__write_buf(git_str *buf, git_packbuilder *pb);
int git_packbuilder__prepare(git_packbuilder *pb);


#endif
