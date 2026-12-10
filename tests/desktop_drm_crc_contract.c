/* Build from repo root: cc -Wall -Wextra -Werror tests/desktop_drm_crc_contract.c -o /tmp/crc-contract */
#define main desktop_drm_smoke_main
#define ioctl fixture_ioctl
#include "../tools/desktop_drm_smoke.c"
#undef ioctl
#undef main

#include <assert.h>
#include <stdarg.h>

static unsigned calls;
static int missing_device, crc_error, active;

int fixture_ioctl(int fd, unsigned long request, ...)
{
	static const unsigned long requests[] = {
		DRM_IOCTL_NVIDIA_GET_CRTC_CRC32,
		DRM_IOCTL_NVIDIA_GET_CRTC_CRC32_V2,
		DRM_IOCTL_MODE_GETCRTC,
	};
	va_list args;

	assert(fd == 42 && calls < 3 && request == requests[calls++]);
	va_start(args, request);
	if (request == DRM_IOCTL_NVIDIA_GET_CRTC_CRC32) {
		assert(va_arg(args, struct drm_nvidia_get_crtc_crc32_params *)->crtc_id == 38);
	} else if (request == DRM_IOCTL_NVIDIA_GET_CRTC_CRC32_V2) {
		assert(va_arg(args, struct drm_nvidia_get_crtc_crc32_v2_params *)->crtc_id == 38);
	} else {
		struct drm_mode_crtc *crtc = va_arg(args, struct drm_mode_crtc *);

		assert(crtc->crtc_id == 38);
		crtc->mode_valid = active;
		va_end(args);
		if (!missing_device)
			return 0;
		errno = ENODEV;
		return -1;
	}
	va_end(args);
	errno = crc_error;
	return crc_error ? -1 : 0;
}

int main(void)
{
	struct smoke_result r = { .first_crtc_id = 38 };

	crc_error = ENODEV;
	assert(check_crtc_crc32(42, &r) && calls == 3);
	calls = 0;
	missing_device = 1;
	assert(!check_crtc_crc32(42, &r) && calls == 3);
	calls = 0;
	missing_device = 0;
	active = 1;
	assert(!check_crtc_crc32(42, &r) && calls == 3);
	calls = 0;
	crc_error = EOPNOTSUPP;
	assert(!check_crtc_crc32(42, &r) && calls == 1);
	calls = 0;
	crc_error = 0;
	assert(!check_crtc_crc32(42, &r) && calls == 1);
	return 0;
}
