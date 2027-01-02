// Draws two colours with OpenGL, without a window, and looks at the picture. Says which card drew it.
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include <stdio.h>
#include <string.h>

static const char *places = "#version 430\nvoid main() { gl_Position = vec4(gl_VertexID % 2 * 4 - 1, gl_VertexID / 2 * 4 - 1, 0, 1); }";
static const char *colours = "#version 430\nout vec4 c; void main() { c = gl_FragCoord.x < 320 ? vec4(1, 0.4, 0, 1) : vec4(0, 0.4, 1, 1); }";
enum { WIDE = 640, HIGH = 480 };
static unsigned char seen[HIGH][WIDE][4];

int main(int count, char **args) {
    EGLDisplay display = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, 0);
    EGLConfig config; EGLint found = 0, kind[] = {EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT, EGL_NONE}, version[] = {EGL_CONTEXT_MAJOR_VERSION, 4, EGL_CONTEXT_MINOR_VERSION, 3, EGL_NONE};
    if (!eglInitialize(display, 0, 0) || !eglBindAPI(EGL_OPENGL_API) || !eglChooseConfig(display, kind, &config, 1, &found)) { puts("EGL: wrong"); return 1; }
    EGLContext context = eglCreateContext(display, found ? config : EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, version);
    if (!eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context)) { printf("OpenGL 4.3: wrong, %x\n", eglGetError()); return 1; }
    const char *card = (const char *)glGetString(GL_RENDERER);

    GLuint to, buffer, vertices, program = glCreateProgram();
    glGenFramebuffers(1, &to); glGenRenderbuffers(1, &buffer); glGenVertexArrays(1, &vertices);
    glBindFramebuffer(GL_FRAMEBUFFER, to); glBindRenderbuffer(GL_RENDERBUFFER, buffer); glBindVertexArray(vertices);
    glRenderbufferStorage(GL_RENDERBUFFER, GL_RGBA8, WIDE, HIGH); glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, buffer);
    GLuint parts[] = {glCreateShader(GL_VERTEX_SHADER), glCreateShader(GL_FRAGMENT_SHADER)};
    glShaderSource(parts[0], 1, &places, 0); glShaderSource(parts[1], 1, &colours, 0);
    for (int n = 0; n < 2; n++) { glCompileShader(parts[n]); glAttachShader(program, parts[n]); }
    glLinkProgram(program); glUseProgram(program); glViewport(0, 0, WIDE, HIGH);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    glReadPixels(0, 0, WIDE, HIGH, GL_RGBA, GL_UNSIGNED_BYTE, seen);

    int right = 0; const unsigned char left[] = {255, 102, 0, 255}, other[] = {0, 102, 255, 255};
    for (int y = 0; y < HIGH; y++) for (int x = 0; x < WIDE; x++) right += !memcmp(seen[y][x], x < WIDE / 2 ? left : other, 4);
    int is_right = right == WIDE * HIGH && !glGetError() && (count < 2 || strstr(card, args[1]));
    printf("drawing with %s: %s\n", card, is_right ? "fine" : "wrong");
    eglTerminate(display);
    return !is_right;
}
