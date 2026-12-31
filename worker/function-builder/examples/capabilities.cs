using System;
using System.Text.Json.Nodes;
using System.Collections.Generic;
public static class Function {
 public static JsonNode? Main(JsonObject p) {
  try {
   if (p["secret"] != null) return new JsonObject { ["secret"] = Falcone.Secret(p["secret"]!.GetValue<string>()) };
   int attempts = p["repeat"]?.GetValue<string>() == "21" ? 21 : 1;
   byte[] requestBody = new byte[] {0, 255, 195, 169};
   if (p["large"] != null) {
    requestBody = new byte[65536];
    for (int i = 0; i < requestBody.Length; i++) requestBody[i] = (byte) (p["large"]!.GetValue<string>() == "text" ? (i % 2 == 0 ? 195 : 169) : i % 256);
   }
   Falcone.Response? r = null;
   for (int i = 0; i < attempts; i++) r = Falcone.Http("POST", p["url"]!.GetValue<string>(), new Dictionary<string,string> { ["x-function"] = "café" }, requestBody);
   var response = r ?? throw new InvalidOperationException("HTTP_FAILED");
   if (p["large"] != null) {
    int sum = 0;
    foreach (var value in response.Body) sum += value;
    return new JsonObject { ["status"] = (int) response.Status, ["length"] = response.Body.Length, ["sum"] = sum, ["headerCount"] = response.Headers.Count };
   }
   var body = new JsonArray();
   foreach (var value in response.Body) body.Add((JsonNode?) JsonValue.Create((int) value));
   var headers = new JsonObject();
   foreach (var header in response.Headers) headers[header.Key] = header.Value;
   return new JsonObject { ["status"] = (int) response.Status, ["headers"] = headers, ["body"] = body, ["text"] = response.Text };
  } catch (Exception error) { return new JsonObject { ["error"] = error.Message }; }
 }
}
