#include "system.h"
#include "basics.h"
#include "rand.h"
#include "reftable-error.h"

uint32_t reftable_rand(void)
{
	return (uint32_t) git_rand_next();
}

int tmpfile_from_pattern(struct reftable_tmpfile *out, const char *pattern)
{
	git_str path = GIT_STR_INIT;
	unsigned tries = 32;

	if (git__suffixcmp(pattern, ".XXXXXX"))
		return REFTABLE_API_ERROR;

	while (tries--) {
		uint64_t rand = git_rand_next();
		int fd;

		git_str_sets(&path, pattern);
		git_str_shorten(&path, 6);
		git_str_encode_hexstr(&path, (void *)&rand, 6);

		if (git_str_oom(&path))
			return REFTABLE_OUT_OF_MEMORY_ERROR;

		if ((fd = p_open(path.ptr, O_CREAT | O_RDWR | O_EXCL | O_CLOEXEC, 0666)) < 0)
			continue;

		/* Simple Git Desktop: README.md, patch 41 */
		if (p_made(fd, path.ptr) < 0) {
			p_close(fd);
			p_unlink(path.ptr);
			git_str_dispose(&path);
			return REFTABLE_IO_ERROR;
		}

		out->path = git_str_detach(&path);
		out->fd = fd;
		return 0;
	}

	git_str_dispose(&path);
	return REFTABLE_IO_ERROR;
}

int tmpfile_close(struct reftable_tmpfile *t)
{
	int ret;

	if (t->fd < 0)
		return 0;
	ret = close(t->fd);
	t->fd = -1;

	if (ret < 0)
		return REFTABLE_IO_ERROR;
	return 0;
}

int tmpfile_delete(struct reftable_tmpfile *t)
{
	int ret;

	if (!t->path)
		return 0;

	tmpfile_close(t);
	if ((ret = unlink(t->path)) < 0)
		return REFTABLE_IO_ERROR;

	reftable_free((char *) t->path);
	t->path = NULL;

	return 0;
}

int tmpfile_rename(struct reftable_tmpfile *t, const char *path)
{
	int ret;

	if (!t->path)
		return REFTABLE_API_ERROR;

	tmpfile_close(t);

	if ((ret = p_rename(t->path, path)) < 0)
		return REFTABLE_IO_ERROR;

	reftable_free((char *) t->path);
	t->path = NULL;

	return 0;
}

struct libgit2_flock {
	char *lock_path;
	char *target_path;
};

int flock_acquire(struct reftable_flock *l, const char *target_path,
		  long timeout_ms)
{
	struct libgit2_flock *flock;
	unsigned multiplier = 1, n = 1;
	size_t lock_path_len;
	uint64_t deadline;
	int fd = -1, error;

	lock_path_len = strlen(target_path) + strlen(".lock") + 1;
	if ((flock = reftable_calloc(sizeof(*flock), 1)) == NULL ||
	    (flock->target_path = reftable_strdup(target_path)) == NULL ||
	    (flock->lock_path = reftable_malloc(lock_path_len)) == NULL) {
		error = REFTABLE_OUT_OF_MEMORY_ERROR;
		goto out;
	}

	snprintf(flock->lock_path, lock_path_len, "%s.lock", target_path);

	deadline = git_time_monotonic() + timeout_ms;

	while (1) {
		uint64_t now, wait_ms;

		if ((fd = p_open(flock->lock_path, O_WRONLY | O_EXCL | O_CREAT, 0666)) >= 0)
			break;
		if (errno != EEXIST) {
			error = REFTABLE_IO_ERROR;
			goto out;
		}

		/* Simple Git Desktop: README.md, patch 101 */
		if (p_lock_refused(flock->lock_path) &&
		    (fd = p_open(flock->lock_path, O_WRONLY | O_EXCL | O_CREAT, 0666)) >= 0)
			break;

		now = git_time_monotonic();
		if (now > deadline) {
			error = REFTABLE_LOCK_ERROR;
			goto out;
		}

		wait_ms = (750 + rand() % 500) * multiplier / 1000;
		multiplier += 2 * n + 1;

		if (multiplier > 1000)
			multiplier = 1000;
		else
			n++;

		/* Simple Git Desktop: README.md, patch 133 */
		poll(NULL, 0, (int) wait_ms);
	}

	/* Simple Git Desktop: README.md, patch 41 */
	if (p_made(fd, flock->lock_path) < 0) {
		p_close(fd);
		fd = -1;
		p_unlink(flock->lock_path);
		error = REFTABLE_IO_ERROR;
		goto out;
	}

	l->priv = flock;
	l->path = flock->lock_path;
	l->fd = fd;

	error = 0;

out:
	if (error) {
		if (flock) {
			reftable_free(flock->target_path);
			reftable_free(flock->lock_path);
		}
		reftable_free(flock);
	}

	return error;
}

int flock_close(struct reftable_flock *l)
{
	int ret;

	if (l->fd < 0)
		return 0;

	ret = p_close(l->fd);
	l->fd = -1;

	if (ret < 0)
		return REFTABLE_IO_ERROR;
	return 0;
}

static void libgit2_flock_release(struct reftable_flock *l)
{
	struct libgit2_flock *flock = l->priv;
	reftable_free(flock->lock_path);
	reftable_free(flock->target_path);
	reftable_free(flock);
	l->priv = NULL;
	l->path = NULL;
}

int flock_release(struct reftable_flock *l)
{
	struct libgit2_flock *flock = l->priv;
	int ret;

	if (!flock)
		return 0;

	flock_close(l);

	if ((ret = p_unlink(flock->lock_path)) < 0)
		goto out;

out:
	libgit2_flock_release(l);
	if (ret < 0)
		return REFTABLE_IO_ERROR;
	return 0;
}

int flock_commit(struct reftable_flock *l)
{
	struct libgit2_flock *flock = l->priv;
	int ret;

	flock_close(l);

	if (!flock)
		return REFTABLE_API_ERROR;

	/*
	 * Simple Git Desktop: as Git does, a lock that could not take the
	 * file's place is deleted. It stayed, and every later write was refused.
	 * See third_party/libgit2-sys/README.md, patch 20.
	 */
	if ((ret = p_rename(flock->lock_path, flock->target_path)) < 0) {
		p_unlink(flock->lock_path);
		goto out;
	}

out:
	libgit2_flock_release(l);
	if (ret < 0)
		return REFTABLE_IO_ERROR;
	return 0;
}

uint64_t reftable_time_ms(void)
{
	return git_time_monotonic();
}

/*
 * Simple Git Desktop: on Windows a file that is mapped cannot be deleted, and a
 * handle is kept for a while here. Git merges tables after a write and tries
 * once to delete the old ones, so each table that was mapped stayed behind.
 * Now a table is read into memory there, as libgit2 does with packed-refs. A
 * larger one than this is still mapped: a copy for each handle would cost more
 * than a file that the next "git pack-refs" deletes.
 * See third_party/libgit2-sys/README.md, patch 27.
 */
#ifdef GIT_WIN32
# define REFTABLE_READ_UP_TO ((size_t)64 * 1024 * 1024)
#else
# define REFTABLE_READ_UP_TO ((size_t)0)
#endif

static int read_whole_table(struct reftable_mmap *out, int fd, size_t len)
{
	unsigned char *data = git__malloc(len);
	size_t done = 0;

	if (!data)
		return REFTABLE_OUT_OF_MEMORY_ERROR;

	while (done < len) {
		ssize_t got = p_read(fd, data + done, len - done);

		/* an error, or the file is shorter than its size said */
		if (got <= 0) {
			git__free(data);
			return REFTABLE_IO_ERROR;
		}
		done += (size_t)got;
	}

	out->priv = NULL;
	out->data = data;
	out->size = len;
	return 0;
}

int reftable_mmap(struct reftable_mmap *out, int fd, size_t len)
{
	git_map *mmap;

	if (len > 0 && len <= REFTABLE_READ_UP_TO)
		return read_whole_table(out, fd, len);

	mmap = git__malloc(sizeof(*mmap));
	if (!mmap)
		return REFTABLE_OUT_OF_MEMORY_ERROR;

	if (p_mmap(mmap, len, GIT_PROT_READ, GIT_MAP_PRIVATE, fd, 0) < 0) {
		git__free(mmap);
		return REFTABLE_IO_ERROR;
	}

	out->priv = mmap;
	out->data = mmap->data;
	out->size = mmap->len;

	return 0;
}

int reftable_munmap(struct reftable_mmap *mmap)
{
	git_map *map = mmap->priv;

	if (!map) {
		git__free(mmap->data);
		memset(mmap, 0, sizeof(*mmap));
		return 0;
	}

	if (p_munmap(map) < 0)
		return REFTABLE_IO_ERROR;
	git__free(map);
	memset(mmap, 0, sizeof(*mmap));
	return 0;
}
