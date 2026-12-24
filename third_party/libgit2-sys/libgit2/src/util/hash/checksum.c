/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

/* Simple Git Desktop: see checksum.h. (For Windows it's in win32.c.) */

#include "hash/checksum.h"

#ifndef GIT_SHA256_WIN32

int git_hash_checksum_ctx_init(git_hash_checksum_ctx *ctx)
{
	return git_hash_checksum_init(ctx);
}

void git_hash_checksum_ctx_cleanup(git_hash_checksum_ctx *ctx)
{
	GIT_UNUSED(ctx);
}

#endif

#if defined(GIT_SHA256_OPENSSL)

int git_hash_checksum_init(git_hash_checksum_ctx *ctx)
{
	if (SHA1_Init(&ctx->c) != 1) {
		git_error_set(GIT_ERROR_SHA, "failed to initialize sha1 context");
		return -1;
	}

	return 0;
}

int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *data, size_t len)
{
	if (SHA1_Update(&ctx->c, data, len) != 1) {
		git_error_set(GIT_ERROR_SHA, "failed to update sha1");
		return -1;
	}

	return 0;
}

int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx)
{
	if (SHA1_Final(out, &ctx->c) != 1) {
		git_error_set(GIT_ERROR_SHA, "failed to finalize sha1");
		return -1;
	}

	return 0;
}

#elif defined(GIT_SHA256_COMMON_CRYPTO)

int git_hash_checksum_init(git_hash_checksum_ctx *ctx)
{
	CC_SHA1_Init(&ctx->c);
	return 0;
}

int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *_data, size_t len)
{
	const unsigned char *data = _data;

	while (len > 0) {
		CC_LONG chunk = (len > (CC_LONG)-1) ? (CC_LONG)-1 : (CC_LONG)len;

		CC_SHA1_Update(&ctx->c, data, chunk);

		data += chunk;
		len -= chunk;
	}

	return 0;
}

int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx)
{
	CC_SHA1_Final(out, &ctx->c);
	return 0;
}

#elif !defined(GIT_SHA256_WIN32)

int git_hash_checksum_init(git_hash_checksum_ctx *ctx)
{
	SHA1DCInit(&ctx->c);
	SHA1DCSetUseDetectColl(&ctx->c, 0);
	return 0;
}

int git_hash_checksum_update(git_hash_checksum_ctx *ctx, const void *data, size_t len)
{
	SHA1DCUpdate(&ctx->c, data, len);
	return 0;
}

int git_hash_checksum_final(unsigned char *out, git_hash_checksum_ctx *ctx)
{
	SHA1DCFinal(out, &ctx->c);
	return 0;
}

#endif
