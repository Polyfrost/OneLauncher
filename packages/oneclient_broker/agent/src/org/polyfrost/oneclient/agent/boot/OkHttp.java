package org.polyfrost.oneclient.agent.boot;

import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;

/**
 * OkHttp 3 and 4 do their own TLS over plain sockets, so account requests
 * made with them never reach the protocol handlers and would carry the fake
 * token to Mojang. {@code ConnectInterceptor.intercept} is answered here for
 * brokered hosts: it runs after the mod's own interceptors (so the request
 * has every header they add) and before any connection is opened. The reply
 * comes back as OkHttp's own Response.
 */
final class OkHttp {
    private OkHttp() {}

    private static Object call(Object target, String name) throws Exception {
        Method m = target.getClass().getMethod(name);
        m.setAccessible(true);
        return m.invoke(target);
    }

    private static final String CONNECT = "okhttp3.internal.connection.ConnectInterceptor";

    /**
     * The package OkHttp was bundled under, e.g. {@code gg.essential.lib.};
     * empty for OkHttp's own. Okio is moved along with it
     */
    static String prefix(Object interceptor) {
        String name = interceptor.getClass().getName();
        return name.endsWith(CONNECT) ? name.substring(0, name.length() - CONNECT.length()) : "";
    }

    static Object intercept(Object interceptor, Object chain) throws Throwable {
        try {
            Object request = call(chain, "request");
            Object url = call(request, "url");
            if (!Exchange.brokered((String) call(url, "host"))) return Hooks.PASS;
            ClassLoader loader = interceptor.getClass().getClassLoader();
            String p = prefix(interceptor);

            List<String[]> headers = new ArrayList<String[]>();
            Object requestHeaders = call(request, "headers");
            Method name = requestHeaders.getClass().getMethod("name", int.class);
            Method value = requestHeaders.getClass().getMethod("value", int.class);
            name.setAccessible(true);
            value.setAccessible(true);
            int count = ((Integer) call(requestHeaders, "size")).intValue();
            for (int i = 0; i < count; i++) {
                Integer index = Integer.valueOf(i);
                headers.add(new String[] {(String) name.invoke(requestHeaders, index),
                        (String) value.invoke(requestHeaders, index)});
            }
            byte[] body = new byte[0];
            Object requestBody = call(request, "body");
            if (requestBody != null) {
                Object type = call(requestBody, "contentType");
                if (type != null && !has(headers, "content-type")) {
                    headers.add(new String[] {"Content-Type", type.toString()});
                }
                Object buffer = Class.forName(p + "okio.Buffer", true, loader).getConstructor().newInstance();
                Class<?> sink = Class.forName(p + "okio.BufferedSink", false, loader);
                Method writeTo = requestBody.getClass().getMethod("writeTo", sink);
                writeTo.setAccessible(true);
                writeTo.invoke(requestBody, buffer);
                body = (byte[]) call(buffer, "readByteArray");
            }

            Object listener = listener(chain);
            event(listener, chain, "requestHeadersStart");
            event(listener, chain, "requestHeadersEnd", request);
            if (requestBody != null) {
                event(listener, chain, "requestBodyStart");
                event(listener, chain, "requestBodyEnd", Long.valueOf(body.length));
            }
            Exchange.Response response = Exchange.send((String) call(request, "method"), url.toString(), headers,
                    body, Exchange.caller(), 90000);
            event(listener, chain, "responseHeadersStart");
            Object built = response(p, loader, request, response);
            event(listener, chain, "responseHeadersEnd", built);
            event(listener, chain, "responseBodyStart");
            event(listener, chain, "responseBodyEnd", Long.valueOf(response.body.length));
            return built;
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    /**
     * The call's EventListener: OkHttp 4 keeps it on the call, OkHttp 3 on
     * the chain. Null if neither is found
     */
    private static Object listener(Object chain) {
        try {
            Object call = call(chain, "call");
            for (Method m : call.getClass().getMethods()) {
                if (m.getName().startsWith("getEventListener") && m.getParameterTypes().length == 0) {
                    m.setAccessible(true);
                    return m.invoke(call);
                }
            }
        } catch (Exception ignored) {
            // OkHttp 3 below
        }
        try {
            return call(chain, "eventListener");
        } catch (Exception e) {
            return null;
        }
    }

    /**
     * Tells the call's listener what a real exchange would: mods log and
     * time requests with these (Essential's request log needs the request
     * and response headers events, and fails the request without them).
     * A listener that throws is ignored, as OkHttp can't do better either
     */
    private static void event(Object listener, Object chain, String name, Object... args) {
        if (listener == null) return;
        try {
            Object call = call(chain, "call");
            for (Method m : listener.getClass().getMethods()) {
                if (m.getName().equals(name) && m.getParameterTypes().length == args.length + 1) {
                    Object[] all = new Object[args.length + 1];
                    all[0] = call;
                    System.arraycopy(args, 0, all, 1, args.length);
                    m.setAccessible(true);
                    m.invoke(listener, all);
                    return;
                }
            }
        } catch (Exception e) {
            Main.log("OkHttp listener " + name + " failed: " + e);
        }
    }

    private static boolean has(List<String[]> headers, String name) {
        for (String[] header : headers) {
            if (header[0].equalsIgnoreCase(name)) return true;
        }
        return false;
    }

    private static Object response(String p, ClassLoader loader, Object request, Exchange.Response response)
            throws Exception {
        List<String> pairs = new ArrayList<String>();
        String contentType = null;
        for (String[] header : response.headers) {
            // the body is already whole and decoded
            if (header[0].equalsIgnoreCase("content-length") || header[0].equalsIgnoreCase("transfer-encoding")
                    || header[0].equalsIgnoreCase("content-encoding")) {
                continue;
            }
            if (header[0].equalsIgnoreCase("content-type")) contentType = header[1];
            pairs.add(header[0]);
            pairs.add(header[1]);
        }
        pairs.add("Content-Length");
        pairs.add(String.valueOf(response.body.length));

        Class<?> headersClass = Class.forName(p + "okhttp3.Headers", true, loader);
        Object headers = headersClass.getMethod("of", String[].class)
                .invoke(null, (Object) pairs.toArray(new String[0]));
        Class<?> mediaType = Class.forName(p + "okhttp3.MediaType", true, loader);
        Object type = contentType == null ? null : mediaType.getMethod("parse", String.class).invoke(null, contentType);
        Class<?> bodyClass = Class.forName(p + "okhttp3.ResponseBody", true, loader);
        Object body = bodyClass.getMethod("create", mediaType, byte[].class).invoke(null, type, response.body);
        Class<?> protocol = Class.forName(p + "okhttp3.Protocol", true, loader);

        Class<?> builderClass = Class.forName(p + "okhttp3.Response$Builder", true, loader);
        Object builder = builderClass.getConstructor().newInstance();
        long now = System.currentTimeMillis();
        builderClass.getMethod("request", Class.forName(p + "okhttp3.Request", false, loader)).invoke(builder, request);
        builderClass.getMethod("protocol", protocol).invoke(builder, protocol.getField("HTTP_1_1").get(null));
        builderClass.getMethod("code", int.class).invoke(builder, Integer.valueOf(response.status));
        builderClass.getMethod("message", String.class).invoke(builder, reason(response.status));
        builderClass.getMethod("headers", headersClass).invoke(builder, headers);
        builderClass.getMethod("body", bodyClass).invoke(builder, body);
        builderClass.getMethod("sentRequestAtMillis", long.class).invoke(builder, Long.valueOf(now));
        builderClass.getMethod("receivedResponseAtMillis", long.class).invoke(builder, Long.valueOf(now));
        return builderClass.getMethod("build").invoke(builder);
    }

    static String reason(int status) {
        switch (status) {
            case 200: return "OK";
            case 204: return "No Content";
            case 400: return "Bad Request";
            case 401: return "Unauthorized";
            case 403: return "Forbidden";
            case 404: return "Not Found";
            case 429: return "Too Many Requests";
            default: return status < 400 ? "OK" : "Error";
        }
    }
}
