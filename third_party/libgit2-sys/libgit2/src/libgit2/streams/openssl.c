/*
 * Copyright (C) the libgit2 contributors. All rights reserved.
 *
 * This file is part of libgit2, distributed under the GNU GPL v2 with
 * a Linking Exception. For full terms see the included COPYING file.
 */

#include "streams/openssl.h"
#include "streams/openssl_legacy.h"
#include "streams/openssl_dynamic.h"

#if defined(GIT_HTTPS_OPENSSL) || defined(GIT_HTTPS_OPENSSL_DYNAMIC)

#include <ctype.h>

#include "common.h"
#include "runtime.h"
#include "settings.h"
#include "posix.h"
#include "stream.h"
#include "net.h"
#include "streams/socket.h"
#include "git2/transport.h"
#include "git2/sys/openssl.h"

#ifndef GIT_WIN32
# include <sys/types.h>
# include <sys/socket.h>
# include <netinet/in.h>
# include <arpa/inet.h>
# include <netdb.h>
#endif

#ifndef GIT_HTTPS_OPENSSL_DYNAMIC
# include <openssl/ssl.h>
# include <openssl/err.h>
# include <openssl/x509v3.h>
# include <openssl/bio.h>
#endif

#ifdef GIT_HTTPS_APPLE_SECTRUST
# include <CoreFoundation/CoreFoundation.h>
# include <Security/Security.h>
#endif

extern char *git__ssl_ciphers;

SSL_CTX *git__ssl_ctx;

#define GIT_SSL_DEFAULT_CIPHERS "TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:DHE-RSA-AES128-GCM-SHA256:DHE-RSA-AES256-GCM-SHA384:DHE-RSA-CHACHA20-POLY1305"


static BIO_METHOD *git_stream_bio_method;
static int init_bio_method(void);

/*
 * OpenSSL is initialized when it's first used, as that reads the
 * certificates of the system. `openssl_ensure_initialized` does the
 * work under a mutex. (Simple Git Desktop: upstream does so only when
 * it loads OpenSSL dynamically.)
 */
git_mutex openssl_mutex;
bool openssl_initialized;

#ifdef GIT_HTTPS_APPLE_SECTRUST
/* Whether the application chose where to find certificates */
static bool custom_cert_locations;
#endif

/**
 * This function aims to clean-up the SSL context which
 * we allocated.
 */
static void shutdown_ssl(void)
{
	if (git_stream_bio_method) {
		BIO_meth_free(git_stream_bio_method);
		git_stream_bio_method = NULL;
	}

	if (git__ssl_ctx) {
		SSL_CTX_free(git__ssl_ctx);
		git__ssl_ctx = NULL;
	}

	/* Simple Git Desktop: a library started again makes a new context */
	openssl_initialized = false;
}

#ifdef VALGRIND
# if !defined(GIT_HTTPS_OPENSSL_LEGACY) && !defined(GIT_HTTPS_OPENSSL_DYNAMIC)

static void *git_openssl_malloc(size_t bytes, const char *file, int line)
{
	GIT_UNUSED(file);
	GIT_UNUSED(line);
	return git__calloc(1, bytes);
}

static void *git_openssl_realloc(void *mem, size_t size, const char *file, int line)
{
	GIT_UNUSED(file);
	GIT_UNUSED(line);
	return git__realloc(mem, size);
}

static void git_openssl_free(void *mem, const char *file, int line)
{
	GIT_UNUSED(file);
	GIT_UNUSED(line);
	git__free(mem);
}
# else /* !GIT_HTTPS_OPENSSL_LEGACY && !GIT_HTTPS_OPENSSL_DYNAMIC */
static void *git_openssl_malloc(size_t bytes)
{
	return git__calloc(1, bytes);
}

static void *git_openssl_realloc(void *mem, size_t size)
{
	return git__realloc(mem, size);
}

static void git_openssl_free(void *mem)
{
	git__free(mem);
}
# endif /* !GIT_HTTPS_OPENSSL_LEGACY && !GIT_HTTPS_OPENSSL_DYNAMIC */
#endif /* VALGRIND */

static int openssl_init(void)
{
	long ssl_opts = SSL_OP_NO_SSLv2 |
	                SSL_OP_NO_SSLv3 |
	                SSL_OP_NO_TLSv1 |
	                SSL_OP_NO_TLSv1_1;
	const char *ciphers = git__ssl_ciphers;
#ifdef VALGRIND
	static bool allocators_initialized = false;
#endif

	/* Older OpenSSL and MacOS OpenSSL doesn't have this */
#ifdef SSL_OP_NO_COMPRESSION
	ssl_opts |= SSL_OP_NO_COMPRESSION;
#endif

#ifdef VALGRIND
	/*
	 * Swap in our own allocator functions that initialize
	 * allocated memory to avoid spurious valgrind warnings.
	 * Don't error on failure; many builds of OpenSSL do not
	 * allow you to set these functions.
	 */
	if (!allocators_initialized) {
	    CRYPTO_set_mem_functions(git_openssl_malloc,
				     git_openssl_realloc,
				     git_openssl_free);
		allocators_initialized = true;
	}
#endif

	OPENSSL_init_ssl(0, NULL);

#ifdef GIT_HTTPS_APPLE_SECTRUST
	custom_cert_locations = false;
#endif

	/*
	 * Despite the name SSLv23_method, this is actually a version-
	 * flexible context, which honors the protocol versions
	 * specified in `ssl_opts`. So we only support TLSv1.2 and
	 * higher.
	 */
	if (!(git__ssl_ctx = SSL_CTX_new(SSLv23_method())))
		goto error;

	SSL_CTX_set_options(git__ssl_ctx, ssl_opts);
	SSL_CTX_set_mode(git__ssl_ctx, SSL_MODE_AUTO_RETRY);
	SSL_CTX_set_verify(git__ssl_ctx, SSL_VERIFY_NONE, NULL);
	if (!SSL_CTX_set_default_verify_paths(git__ssl_ctx))
		goto error;

	if (!ciphers)
		ciphers = GIT_SSL_DEFAULT_CIPHERS;

	if(!SSL_CTX_set_cipher_list(git__ssl_ctx, ciphers))
		goto error;

	if (init_bio_method() < 0)
		goto error;

	return git_runtime_shutdown_register(shutdown_ssl);

error:
	git_error_set(GIT_ERROR_NET, "could not initialize openssl: %s",
		ERR_error_string(ERR_get_error(), NULL));
	SSL_CTX_free(git__ssl_ctx);
	git__ssl_ctx = NULL;
	return -1;
}

int git_openssl_stream_global_init(void)
{
	if (git_mutex_init(&openssl_mutex) != 0)
		return -1;

	return 0;
}

static int openssl_ensure_initialized(void)
{
	int error = 0;

	if (git_mutex_lock(&openssl_mutex) != 0) {
		git_error_set(GIT_ERROR_THREAD, "could not lock the start of openssl");
		return -1;
	}

	if (!openssl_initialized) {
#ifdef GIT_HTTPS_OPENSSL_DYNAMIC
		if ((error = git_openssl_stream_dynamic_init()) == 0)
#endif
			error = openssl_init();

		openssl_initialized = !error;
	}

	error |= git_mutex_unlock(&openssl_mutex);
	return error;
}

#if !defined(GIT_HTTPS_OPENSSL_LEGACY) && !defined(GIT_HTTPS_OPENSSL_DYNAMIC)
int git_openssl_set_locking(void)
{
# ifdef GIT_THREADS
	return 0;
# else
	git_error_set(GIT_ERROR_THREAD, "libgit2 was not built with threads");
	return -1;
# endif
}
#endif


typedef struct {
	git_stream parent;
	git_stream *io;
	int owned;
	bool connected;
	char *host;
	SSL *ssl;
	git_cert_x509 cert_info;
	int io_error; /* Simple Git Desktop: what `io` failed with last */
	bool no_wait; /* Simple Git Desktop: read only what is there */
	bool is_limited; /* Simple Git Desktop: by the person's setting (patch 128) */
} openssl_stream;

static int bio_create(BIO *b)
{
	BIO_set_init(b, 1);
	BIO_set_data(b, NULL);

	return 1;
}

static int bio_destroy(BIO *b)
{
	if (!b)
		return 0;

	BIO_set_data(b, NULL);

	return 1;
}

static int bio_read(BIO *b, char *buf, int len)
{
	openssl_stream *st = (openssl_stream *) BIO_get_data(b);
	int ret;

	BIO_clear_retry_flags(b);

	if (st->no_wait && (!st->io->has_answer || !st->io->has_answer(st->io))) {
		BIO_set_retry_read(b);
		return -1;
	}

	ret = (int) git_stream_read(st->io, buf, len);

	if (ret < 0)
		st->io_error = ret;

	return ret;
}

static int bio_write(BIO *b, const char *buf, int len)
{
	openssl_stream *st = (openssl_stream *) BIO_get_data(b);
	int ret;

	/* Simple Git Desktop: those of a look that did not wait (patch 122) */
	BIO_clear_retry_flags(b);

	ret = (int) git_stream_write(st->io, buf, len, 0);

	if (ret < 0)
		st->io_error = ret;

	return ret;
}

static long bio_ctrl(BIO *b, int cmd, long num, void *ptr)
{
	GIT_UNUSED(b);
	GIT_UNUSED(num);
	GIT_UNUSED(ptr);

	if (cmd == BIO_CTRL_FLUSH)
		return 1;

	return 0;
}

static int bio_gets(BIO *b, char *buf, int len)
{
	GIT_UNUSED(b);
	GIT_UNUSED(buf);
	GIT_UNUSED(len);
	return -1;
}

static int bio_puts(BIO *b, const char *str)
{
	return bio_write(b, str, strlen(str));
}

static int init_bio_method(void)
{
	/* Set up the BIO_METHOD we use for wrapping our own stream implementations */
	git_stream_bio_method = BIO_meth_new(BIO_TYPE_SOURCE_SINK | BIO_get_new_index(), "git_stream");
	GIT_ERROR_CHECK_ALLOC(git_stream_bio_method);

	BIO_meth_set_write(git_stream_bio_method, bio_write);
	BIO_meth_set_read(git_stream_bio_method, bio_read);
	BIO_meth_set_puts(git_stream_bio_method, bio_puts);
	BIO_meth_set_gets(git_stream_bio_method, bio_gets);
	BIO_meth_set_ctrl(git_stream_bio_method, bio_ctrl);
	BIO_meth_set_create(git_stream_bio_method, bio_create);
	BIO_meth_set_destroy(git_stream_bio_method, bio_destroy);

	return 0;
}

static int ssl_set_error(SSL *ssl, int error)
{
	int err;
	unsigned long e;

	err = SSL_get_error(ssl, error);

	GIT_ASSERT(err != SSL_ERROR_WANT_READ);
	GIT_ASSERT(err != SSL_ERROR_WANT_WRITE);

	switch (err) {
	case SSL_ERROR_WANT_CONNECT:
	case SSL_ERROR_WANT_ACCEPT:
		git_error_set(GIT_ERROR_SSL, "SSL error: connection failure");
		break;
	case SSL_ERROR_WANT_X509_LOOKUP:
		git_error_set(GIT_ERROR_SSL, "SSL error: x509 error");
		break;
	case SSL_ERROR_SYSCALL:
		e = ERR_get_error();
		if (e > 0) {
			char errmsg[256];
			ERR_error_string_n(e, errmsg, sizeof(errmsg));
			git_error_set(GIT_ERROR_NET, "SSL error: %s", errmsg);
			break;
		} else if (error < 0) {
			git_error_set(GIT_ERROR_OS, "SSL error: syscall failure");
			break;
		}
		git_error_set(GIT_ERROR_SSL, "SSL error: received early EOF");
		return GIT_EEOF;
		break;
	case SSL_ERROR_SSL:
	{
		char errmsg[256];
		e = ERR_get_error();
		ERR_error_string_n(e, errmsg, sizeof(errmsg));
		git_error_set(GIT_ERROR_SSL, "SSL error: %s", errmsg);
		break;
	}
	case SSL_ERROR_NONE:
	case SSL_ERROR_ZERO_RETURN:
	default:
		git_error_set(GIT_ERROR_SSL, "SSL error: unknown error");
		break;
	}
	return -1;
}

static int ssl_teardown(SSL *ssl)
{
	int ret;

	ret = SSL_shutdown(ssl);
	if (ret < 0)
		ret = ssl_set_error(ssl, ret);
	else
		ret = 0;

	return ret;
}

typedef struct {
	unsigned char bytes[sizeof(struct in6_addr)];
	size_t len;
	char text[INET6_ADDRSTRLEN];
} host_address;

/*
 * Simple Git Desktop: README.md, patch 140. What the system takes for an address
 * is one here, too, in every spelling. Answers GEN_IPADD, GEN_DNS or -1.
 */
static int host_type(host_address *out, const char *host)
{
	struct addrinfo hints = {0}, *info = NULL;
	const void *bytes = NULL;
	size_t len = strlen(host);
	char *name;

	name = git__strndup(host, (len && host[len - 1] == '.') ? len - 1 : len);
	GIT_ERROR_CHECK_ALLOC(name);

	hints.ai_flags = AI_NUMERICHOST;
	hints.ai_socktype = SOCK_STREAM;
	out->len = 0;

	if (*name && p_getaddrinfo(name, NULL, &hints, &info) == 0 && info) {
		if (info->ai_family == AF_INET) {
			bytes = &((struct sockaddr_in *)info->ai_addr)->sin_addr;
			out->len = sizeof(struct in_addr);
		} else if (info->ai_family == AF_INET6) {
			bytes = &((struct sockaddr_in6 *)info->ai_addr)->sin6_addr;
			out->len = sizeof(struct in6_addr);
		}

		if (bytes) {
			memcpy(out->bytes, bytes, out->len);

			if (!inet_ntop(info->ai_family, bytes, out->text, sizeof(out->text)))
				out->text[0] = '\0';
		}

		p_freeaddrinfo(info);
	}

	git__free(name);
	return out->len > 0 ? GEN_IPADD : GEN_DNS;
}

/*
 * One name of a certificate, as it stands there: it counts as a whole or not at
 * all. An address has to be the same.
 */
static bool name_matches(
	const char *host, int type, const unsigned char *name, int len)
{
	char *str;
	bool matches;

	if (!name || len <= 0 || memchr(name, '\0', len) ||
	    (str = git__strndup((const char *)name, len)) == NULL)
		return false;

	matches = (type == GEN_IPADD) ?
		!git__strcasecmp(host, str) :
		git_net_hostname_matches_cert(host, str);

	git__free(str);
	return matches;
}

/* The last one, when there are several */
static bool common_name_matches(X509 *cert, const char *host, int type)
{
	X509_NAME *subject = X509_get_subject_name(cert);
	ASN1_STRING *str;
	unsigned char *utf8 = NULL;
	bool matches;
	int i = -1, j, len;

	if (!subject)
		return false;

	while ((j = X509_NAME_get_index_by_NID(subject, NID_commonName, i)) >= 0)
		i = j;

	if (i < 0 ||
	    (str = X509_NAME_ENTRY_get_data(X509_NAME_get_entry(subject, i))) == NULL)
		return false;

	/* Work around a bug in OpenSSL whereby ASN1_STRING_to_UTF8 fails if it's already in utf-8 */
	if (ASN1_STRING_type(str) == V_ASN1_UTF8STRING)
		return name_matches(host, type,
			ASN1_STRING_get0_data(str), ASN1_STRING_length(str));

	if ((len = ASN1_STRING_to_UTF8(&utf8, str)) < 0)
		return false;

	matches = name_matches(host, type, utf8, len);
	OPENSSL_free(utf8);
	return matches;
}

#ifdef GIT_HTTPS_APPLE_SECTRUST

/*
 * `SecTrustEvaluateWithError` replaced `SecTrustEvaluate`
 * in macOS 10.14 and iOS 12.
 */
#if (defined(__MAC_OS_X_VERSION_MIN_REQUIRED) && \
     __MAC_OS_X_VERSION_MIN_REQUIRED >= 101400) || \
    (defined(__IPHONE_OS_VERSION_MIN_REQUIRED) && \
     __IPHONE_OS_VERSION_MIN_REQUIRED >= 120000)
# define GIT_SECTRUST_EVALUATE_WITH_ERROR 1
#endif

static bool sectrust_evaluate(SecTrustRef trust)
{
#ifdef GIT_SECTRUST_EVALUATE_WITH_ERROR
	return SecTrustEvaluateWithError(trust, NULL);
#else
	SecTrustResultType result;

	return SecTrustEvaluate(trust, &result) == noErr &&
	       (result == kSecTrustResultProceed ||
	        result == kSecTrustResultUnspecified);
#endif
}

/* Ask the system whether it trusts the certificates that the server sent */
static bool sectrust_trusts(SSL *ssl, const char *host)
{
	STACK_OF(X509) *chain = SSL_get_peer_cert_chain(ssl);
	CFMutableArrayRef certs = NULL;
	CFStringRef hostname = NULL;
	SecPolicyRef policy = NULL;
	SecTrustRef trust = NULL;
	bool trusted = false;
	int i;

	if (sk_X509_num(chain) <= 0)
		return false;

	certs = CFArrayCreateMutable(NULL, 0, &kCFTypeArrayCallBacks);
	hostname = CFStringCreateWithCString(NULL, host, kCFStringEncodingUTF8);

	if (!certs || !hostname)
		goto done;

	for (i = 0; i < sk_X509_num(chain); i++) {
		unsigned char *der = NULL;
		int len = i2d_X509(sk_X509_value(chain, i), &der);
		CFDataRef data;
		SecCertificateRef cert;

		if (len < 0)
			goto done;

		data = CFDataCreate(NULL, der, len);
		OPENSSL_free(der);

		cert = data ? SecCertificateCreateWithData(NULL, data) : NULL;

		if (data)
			CFRelease(data);

		if (!cert)
			goto done;

		CFArrayAppendValue(certs, cert);
		CFRelease(cert);
	}

	if ((policy = SecPolicyCreateSSL(true, hostname)) != NULL &&
	    SecTrustCreateWithCertificates(certs, policy, &trust) == noErr)
		trusted = sectrust_evaluate(trust);

done:
	if (trust)
		CFRelease(trust);
	if (policy)
		CFRelease(policy);
	if (hostname)
		CFRelease(hostname);
	if (certs)
		CFRelease(certs);

	return trusted;
}

#endif

static bool chain_trusted(SSL *ssl, const char *host)
{
	if (SSL_get_verify_result(ssl) == X509_V_OK)
		return true;

#ifdef GIT_HTTPS_APPLE_SECTRUST
	/* The application's certificate locations replace the system's */
	if (!custom_cert_locations)
		return sectrust_trusts(ssl, host);
#else
	GIT_UNUSED(host);
#endif

	return false;
}

static int verify_server_cert(SSL *ssl, const char *host)
{
	X509 *cert;
	GENERAL_NAMES *alts;
	host_address addr;
	int type, found = -1, i;
	bool matched = false, has_names;

	if (!chain_trusted(ssl, host)) {
		git_error_set(GIT_ERROR_SSL, "the SSL certificate is invalid");
		return GIT_ECERTIFICATE;
	}

	if ((type = host_type(&addr, host)) < 0)
		return -1;

	if (type == GEN_IPADD)
		host = addr.text;

	cert = SSL_get_peer_certificate(ssl);
	if (!cert) {
		git_error_set(GIT_ERROR_SSL, "the server did not provide a certificate");
		return -1;
	}

	/*
	 * The alternative names. A host name counts only against host names, an
	 * address only against addresses. With one of either kind the common name
	 * says nothing any more, nor with names that can't be read.
	 */
	alts = X509_get_ext_d2i(cert, NID_subject_alt_name, &found, NULL);
	has_names = (!alts && found != -1);

	for (i = 0; alts && i < sk_GENERAL_NAME_num(alts) && !matched; i++) {
		const GENERAL_NAME *gn = sk_GENERAL_NAME_value(alts, i);
		const unsigned char *name;
		int len;

		if (gn->type != GEN_DNS && gn->type != GEN_IPADD)
			continue;

		has_names = true;

		if (gn->type != type)
			continue;

		name = ASN1_STRING_get0_data(gn->d.ia5);
		len = ASN1_STRING_length(gn->d.ia5);

		if (type == GEN_DNS)
			matched = name_matches(host, type, name, len);
		else
			matched = (len >= 0 && (size_t)len == addr.len &&
			           memcmp(name, addr.bytes, addr.len) == 0);
	}

	GENERAL_NAMES_free(alts);

	if (!has_names)
		matched = common_name_matches(cert, host, type);

	X509_free(cert);

	if (!matched) {
		git_error_set(GIT_ERROR_SSL, "hostname does not match certificate");
		return GIT_ECERTIFICATE;
	}

	return 0;
}

/*
 * Simple Git Desktop: `ssl_set_error` answers -1 for whatever went wrong. A
 * timeout of the socket below keeps its code and its message.
 */
static int openssl_failed(openssl_stream *st, int ret)
{
	if (st->io_error == GIT_TIMEOUT || st->io_error == GIT_EUSER)
		return st->io_error;

	return ssl_set_error(st->ssl, ret);
}

/*
 * Simple Git Desktop: README.md, patch 128. Tells it when the handshake ended for
 * want of a version of TLS that both sides take.
 */
static void openssl_tell_version(openssl_stream *st)
{
#ifndef GIT_HTTPS_OPENSSL_DYNAMIC
	unsigned long e = ERR_peek_error();

	if (st->is_limited && ERR_GET_LIB(e) == ERR_LIB_SSL &&
	    (ERR_GET_REASON(e) == SSL_R_UNSUPPORTED_PROTOCOL ||
	     ERR_GET_REASON(e) == SSL_R_TLSV1_ALERT_PROTOCOL_VERSION))
		git_server_wait__tell(GIT_SERVER_WAIT_NO_TLS);
#else
	GIT_UNUSED(st);
#endif
}

static int openssl_connect(git_stream *stream)
{
	int ret;
	BIO *bio;
	openssl_stream *st = (openssl_stream *) stream;

	if (st->owned && (ret = git_stream_connect(st->io)) < 0)
		return ret;

	bio = BIO_new(git_stream_bio_method);
	GIT_ERROR_CHECK_ALLOC(bio);

	BIO_set_data(bio, st);
	SSL_set_bio(st->ssl, bio, bio);

	/* specify the host in case SNI is needed */
#ifdef SSL_CTRL_SET_TLSEXT_HOSTNAME
	SSL_set_tlsext_host_name(st->ssl, st->host);
#endif

	st->io_error = 0;

	if ((ret = SSL_connect(st->ssl)) <= 0) {
		openssl_tell_version(st);
		return openssl_failed(st, ret);
	}

	st->connected = true;

	return verify_server_cert(st->ssl, st->host);
}

static int openssl_certificate(git_cert **out, git_stream *stream)
{
	openssl_stream *st = (openssl_stream *) stream;
	X509 *cert = SSL_get_peer_certificate(st->ssl);
	unsigned char *guard, *encoded_cert = NULL;
	int error, len;

	/* Retrieve the length of the certificate first */
	len = i2d_X509(cert, NULL);
	if (len < 0) {
		git_error_set(GIT_ERROR_NET, "failed to retrieve certificate information");
		error = -1;
		goto out;
	}

	encoded_cert = git__malloc(len);
	GIT_ERROR_CHECK_ALLOC(encoded_cert);
	/* i2d_X509 makes 'guard' point to just after the data */
	guard = encoded_cert;

	len = i2d_X509(cert, &guard);
	if (len < 0) {
		git_error_set(GIT_ERROR_NET, "failed to retrieve certificate information");
		error = -1;
		goto out;
	}

	st->cert_info.parent.cert_type = GIT_CERT_X509;
	st->cert_info.data = encoded_cert;
	st->cert_info.len = len;
	encoded_cert = NULL;

	*out = &st->cert_info.parent;
	error = 0;

out:
	git__free(encoded_cert);
	X509_free(cert);
	return error;
}

static int openssl_set_proxy(git_stream *stream, const git_proxy_options *proxy_opts)
{
	openssl_stream *st = (openssl_stream *) stream;

	return git_stream_set_proxy(st->io, proxy_opts);
}

static ssize_t openssl_write(git_stream *stream, const char *data, size_t data_len, int flags)
{
	openssl_stream *st = (openssl_stream *) stream;
	int ret, len = min(data_len, INT_MAX);

	GIT_UNUSED(flags);

	st->io_error = 0;

	if ((ret = SSL_write(st->ssl, data, len)) <= 0)
		return openssl_failed(st, ret);

	return ret;
}

static ssize_t openssl_read(git_stream *stream, void *data, size_t len)
{
	openssl_stream *st = (openssl_stream *) stream;
	int ret;

	st->io_error = 0;

	if ((ret = SSL_read(st->ssl, data, len)) <= 0) {
		/*
		 * Simple Git Desktop: README.md, patch 91. The other side said
		 * that this is the end, which a cut connection does not say.
		 */
		if (!st->io_error && SSL_get_error(st->ssl, ret) == SSL_ERROR_ZERO_RETURN)
			return 0;

		return openssl_failed(st, ret);
	}

	return ret;
}

static int openssl_close(git_stream *stream)
{
	openssl_stream *st = (openssl_stream *) stream;
	int error = 0;

	if (st->connected && ssl_teardown(st->ssl) < 0)
		error = -1;

	st->connected = false;

	/*
	 * Simple Git Desktop: README.md, patch 136. TLS can't end a session that
	 * was broken off; its connection is closed all the same.
	 */
	if (st->owned && git_stream_close(st->io) < 0)
		error = -1;

	return error;
}

#ifndef GIT_HTTPS_OPENSSL_DYNAMIC
/*
 * Simple Git Desktop: any waiting byte counts, also one that is no answer (a
 * session ticket, the alert that ends the connection).
 */
static int openssl_is_quiet(git_stream *stream)
{
	openssl_stream *st = (openssl_stream *) stream;

	return st->connected &&
	       !SSL_has_pending(st->ssl) &&
	       !SSL_get_shutdown(st->ssl) &&
	       st->io->is_quiet && st->io->is_quiet(st->io);
}

/* Simple Git Desktop: takes in what has come, and waits for nothing */
static int openssl_has_answer(git_stream *stream)
{
	openssl_stream *st = (openssl_stream *) stream;
	char byte;
	int ret;

	if (!st->connected || (SSL_get_shutdown(st->ssl) & SSL_RECEIVED_SHUTDOWN))
		return 0;

	if (SSL_pending(st->ssl) > 0)
		return 1;

	if (openssl_is_quiet(stream))
		return 0;

	st->no_wait = 1;
	ret = SSL_peek(st->ssl, &byte, 1);
	st->no_wait = 0;

	/* (what went wrong is found again by the next read or write) */
	ERR_clear_error();
	st->io_error = 0;
	git_error_clear();

	return ret > 0;
}

/* Simple Git Desktop: README.md, patch 128 */
static int openssl_limit_tls(git_stream *stream)
{
	openssl_stream *st = (openssl_stream *) stream;

	st->is_limited = 1;

	if (git_server_wait__ask(GIT_SERVER_WAIT_LEAST_TLS, 12) > 12 &&
	    !SSL_set_min_proto_version(st->ssl, TLS1_3_VERSION)) {
		git_error_set(GIT_ERROR_SSL, "TLS 1.3 is asked for and is not available");
		return -1;
	}

	return 0;
}
#endif

static void openssl_free(git_stream *stream)
{
	openssl_stream *st = (openssl_stream *) stream;

	if (st->owned)
		git_stream_free(st->io);

	SSL_free(st->ssl);
	git__free(st->host);
	git__free(st->cert_info.data);
	git__free(st);
}

static int openssl_stream_wrap(
	git_stream **out,
	git_stream *in,
	const char *host,
	int owned)
{
	openssl_stream *st;

	GIT_ASSERT_ARG(out);
	GIT_ASSERT_ARG(in);
	GIT_ASSERT_ARG(host);

	st = git__calloc(1, sizeof(openssl_stream));
	GIT_ERROR_CHECK_ALLOC(st);

	st->io = in;
	st->owned = owned;

	st->ssl = SSL_new(git__ssl_ctx);
	if (st->ssl == NULL) {
		git_error_set(GIT_ERROR_SSL, "failed to create ssl object");
		git__free(st);
		return -1;
	}

	st->host = git__strdup(host);
	GIT_ERROR_CHECK_ALLOC(st->host);

	st->parent.version = GIT_STREAM_VERSION;
	st->parent.encrypted = 1;
	st->parent.proxy_support = git_stream_supports_proxy(st->io);
	st->parent.connect = openssl_connect;
	st->parent.certificate = openssl_certificate;
	st->parent.set_proxy = openssl_set_proxy;
	st->parent.read = openssl_read;
	st->parent.write = openssl_write;
	st->parent.close = openssl_close;
	st->parent.free = openssl_free;
#ifndef GIT_HTTPS_OPENSSL_DYNAMIC
	st->parent.is_quiet = openssl_is_quiet;
	st->parent.has_answer = openssl_has_answer;
	st->parent.limit_tls = openssl_limit_tls;
#endif

	*out = (git_stream *) st;
	return 0;
}

int git_openssl_stream_wrap(git_stream **out, git_stream *in, const char *host)
{
	if (openssl_ensure_initialized() < 0)
		return -1;

	return openssl_stream_wrap(out, in, host, 0);
}

int git_openssl_stream_new(git_stream **out, const char *host, const char *port)
{
	git_stream *stream = NULL;
	int error;

	GIT_ASSERT_ARG(out);
	GIT_ASSERT_ARG(host);
	GIT_ASSERT_ARG(port);

	if (openssl_ensure_initialized() < 0)
		return -1;

	if ((error = git_socket_stream_new(&stream, host, port)) < 0)
		return error;

	if ((error = openssl_stream_wrap(out, stream, host, 1)) < 0) {
		git_stream_close(stream);
		git_stream_free(stream);
	}

	return error;
}

int git_openssl__set_cert_location(const char *file, const char *path)
{
	if (openssl_ensure_initialized() < 0)
		return -1;

	if (SSL_CTX_load_verify_locations(git__ssl_ctx, file, path) == 0) {
		char errmsg[256];

		ERR_error_string_n(ERR_get_error(), errmsg, sizeof(errmsg));
		git_error_set(GIT_ERROR_SSL, "OpenSSL error: failed to load certificates: %s",
			errmsg);

		return -1;
	}

#ifdef GIT_HTTPS_APPLE_SECTRUST
	custom_cert_locations = true;
#endif

	return 0;
}

int git_openssl__add_x509_cert(X509 *cert)
{
	X509_STORE *cert_store;

	if (openssl_ensure_initialized() < 0)
		return -1;

	if (!(cert_store = SSL_CTX_get_cert_store(git__ssl_ctx)))
		return -1;

	if (cert && X509_STORE_add_cert(cert_store, cert) == 0) {
		git_error_set(GIT_ERROR_SSL, "OpenSSL error: failed to add raw X509 certificate");
		return -1;
	}

	return 0;
}

int git_openssl__reset_context(void)
{
	shutdown_ssl();
	return openssl_init();
}

#else

#include "stream.h"
#include "git2/sys/openssl.h"

int git_openssl_stream_global_init(void)
{
	return 0;
}

int git_openssl_set_locking(void)
{
	git_error_set(GIT_ERROR_SSL, "libgit2 was not built with OpenSSL support");
	return -1;
}

#endif
