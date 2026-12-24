// Transfers from a USB webcam's picture endpoint (UsbCam.kt), over the kernel's usbfs. Android's USB
// calls have no isochronous transfers, which nearly every webcam uses.
#include <errno.h>
#include <jni.h>
#include <linux/usbdevice_fs.h>
#include <poll.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>

struct cam {
    int fd, iso, packet, packets, count, out;
    uint8_t *data;
    struct usbdevfs_urb **urbs;
};

static int submit(struct cam *c, int i) {
    struct usbdevfs_urb *u = c->urbs[i];
    int endpoint = u->endpoint;
    memset(u, 0, sizeof *u + (c->iso ? c->packets : 0) * sizeof(struct usbdevfs_iso_packet_desc));
    u->endpoint = endpoint;
    u->type = c->iso ? USBDEVFS_URB_TYPE_ISO : USBDEVFS_URB_TYPE_BULK;
    u->flags = c->iso ? USBDEVFS_URB_ISO_ASAP : 0;
    u->buffer = c->data + (size_t)i * c->packet * c->packets;
    u->buffer_length = c->packet * c->packets;
    u->number_of_packets = c->iso ? c->packets : 0;
    u->usercontext = (void *)(intptr_t)i;
    for (int p = 0; c->iso && p < c->packets; p++) u->iso_frame_desc[p].length = c->packet;
    if (ioctl(c->fd, USBDEVFS_SUBMITURB, u) < 0) return -1;
    c->out++;
    return 0;
}

static void end(struct cam *c) {
    for (int i = 0; i < c->count; i++) if (c->urbs[i]) ioctl(c->fd, USBDEVFS_DISCARDURB, c->urbs[i]);
    // The kernel writes into these buffers until each transfer is handed back.
    while (c->out > 0) {
        struct usbdevfs_urb *u;
        if (ioctl(c->fd, USBDEVFS_REAPURB, &u) < 0) {
            if (errno == EINTR) continue;
            break;
        }
        c->out--;
    }
    for (int i = 0; i < c->count; i++) free(c->urbs[i]);
    free(c->urbs);
    free(c->data);
    free(c);
}

/** Starts `count` transfers of `packets` packets each (one for a bulk endpoint). 0: it could not. */
JNIEXPORT jlong JNICALL Java_com_pcremote_stream2_UsbCamNative_open(JNIEnv *env, jobject self, jint fd, jint endpoint, jboolean iso, jint packet, jint packets, jint count) {
    struct cam *c = calloc(1, sizeof *c);
    if (!c) return 0;
    c->fd = fd; c->iso = iso; c->packet = packet; c->packets = iso ? packets : 1; c->count = count;
    c->data = malloc((size_t)count * c->packet * c->packets);
    c->urbs = calloc(count, sizeof *c->urbs);
    if (!c->urbs) c->count = 0;
    int ok = c->data && c->urbs;
    for (int i = 0; ok && i < count; i++) {
        c->urbs[i] = calloc(1, sizeof **c->urbs + (iso ? packets : 0) * sizeof(struct usbdevfs_iso_packet_desc));
        if (!c->urbs[i]) { ok = 0; break; }
        c->urbs[i]->endpoint = endpoint;
        ok = submit(c, i) == 0;
    }
    if (ok) return (jlong)(intptr_t)c;
    end(c);
    return 0;
}

/**
 * Waits for the next transfer and copies its packets, one after the other, to `out` and their sizes
 * (-1: it arrived damaged) to `sizes`. How many packets; 0 when none came in time, -1 when the camera
 * is gone.
 */
JNIEXPORT jint JNICALL Java_com_pcremote_stream2_UsbCamNative_read(JNIEnv *env, jobject self, jlong handle, jbyteArray out, jintArray sizes, jint timeout) {
    struct cam *c = (struct cam *)(intptr_t)handle;
    struct usbdevfs_urb *u;
    if (ioctl(c->fd, USBDEVFS_REAPURBNDELAY, &u) < 0) {
        if (errno != EAGAIN && errno != EINTR) return -1;
        struct pollfd p = {.fd = c->fd, .events = POLLOUT};
        poll(&p, 1, timeout);
        if (ioctl(c->fd, USBDEVFS_REAPURBNDELAY, &u) < 0) return errno == EAGAIN || errno == EINTR ? 0 : -1;
    }
    c->out--;
    int i = (int)(intptr_t)u->usercontext;
    if (u->status == -ENODEV || u->status == -ESHUTDOWN || (!c->iso && u->status == -EPIPE)) return -1;
    jint len[128];
    int n = 0, at = 0;
    if (c->iso) {
        for (; n < c->packets && n < 128; n++) {
            int size = u->iso_frame_desc[n].status == 0 ? (int)u->iso_frame_desc[n].actual_length : -1;
            len[n] = size;
            if (size > 0) {
                (*env)->SetByteArrayRegion(env, out, at, size, (jbyte *)u->buffer + n * c->packet);
                at += size;
            }
        }
    } else {
        len[0] = u->status == 0 ? u->actual_length : -1;
        if (len[0] > 0) (*env)->SetByteArrayRegion(env, out, 0, len[0], (jbyte *)u->buffer);
        n = 1;
    }
    (*env)->SetIntArrayRegion(env, sizes, 0, n, len);
    if ((*env)->ExceptionCheck(env)) return -1;
    return submit(c, i) < 0 ? -1 : n;
}

JNIEXPORT void JNICALL Java_com_pcremote_stream2_UsbCamNative_close(JNIEnv *env, jobject self, jlong handle) {
    end((struct cam *)(intptr_t)handle);
}
