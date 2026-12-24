/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#ifndef INCLUDE_hash_checksum_h__
#define INCLUDE_hash_checksum_h__

/*
 * Simple Git Desktop: SHA-1 as a checksum, without the search for a collision
 * attack: the same number, several times as fast. It's for what only tells
 * damage. It comes from the library that SHA-256 comes from. See
 * third_party/libgit2-sys/README.md, patch 63.
 */

#include "hash/sha.h"

#if defined(GIT_SHA256_OPENSSL)
# include <openssl/sha.h>
typedef struct { SHA_CTX c; } git_hash_checksum_ctx;
#elif defined(GIT_SHA256_COMMON_CRYPTO)
# include <CommonCrypto/CommonDigest.h>
typedef struct { CC_SHA1_CTX c; } git_hash_checksum_ctx;
#elif defined(GIT_SHA256_WIN32)
typedef struct { git_hash_win32_ctx c; } git_hash_checksum_ctx;
#else
# include "sha1dc/sha1.h"
typedef struct { SHA1_CTX c; } git_hash_checksum_ctx;
#endif

int git_hash_checksum_ctx_init(git_hash_checksum_ctx *ctx);
void git_hash_checksum_ctx_cleanup(git_hash_checksum_ctx *ctx);

int git_hash_checksum_init(git_hash_checksum_ctx *ctx);
int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *data, size_t len);
int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx);

#endif
