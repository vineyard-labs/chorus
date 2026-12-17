package garden.vayne.chorus.core

import java.security.MessageDigest
import java.util.Locale
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import uniffi.chorus_ffi.dualTemplate
import uniffi.chorus_ffi.identityResolve
import uniffi.chorus_ffi.needsForOps
import uniffi.chorus_ffi.relationTemplates

/** R2r device resolver bindings: DTO fields not yet in resolver fixtures, templates and needsForOps. */
class IdentityBindingsTest {
    private fun jv(text: String): Any? = JSONTokener(text).nextValue()
    private fun cfgOf(configJson: String): JSONObject = JSONObject().put("config", JSONObject(configJson))
    private fun resolve(cfg: JSONObject, moment: JSONObject): JSONObject =
        JSONTokener(identityResolve(cfg.toString(), moment.toString())).nextValue() as JSONObject
    private fun expectError(what: String, block: () -> Unit) {
        try {
            block()
        } catch (_: Exception) {
            return
        }
        fail("$what: expected an error")
    }
    private fun stableId(account: String, name: String): String {
        val digest = MessageDigest.getInstance("SHA-256")
            .digest("chorus.identity:$account:$name".toByteArray(Charsets.UTF_8))
        val b = digest.copyOfRange(0, 16)
        b[6] = ((b[6].toInt() and 0x0f) or 0x80).toByte()
        b[8] = ((b[8].toInt() and 0x3f) or 0x80).toByte()
        val hex = b.joinToString("") { "%02x".format(it) }
        return "${hex.substring(0, 8)}-${hex.substring(8, 12)}-${hex.substring(12, 16)}-" +
            "${hex.substring(16, 20)}-${hex.substring(20)}"
    }
    private fun normalized(value: Any?): Any? = when (value) {
        null, JSONObject.NULL -> null
        is JSONObject -> value.keys().asSequence().sorted().associateWith { normalized(value.get(it)) }
        is JSONArray -> (0 until value.length()).map { normalized(value.get(it)) }
        else -> value
    }

    @Test
    fun listed_is_ordered_direct_edges_only_and_next_expiry_is_timed_bounds() {
        val cfg = cfgOf(
            """
            {"account_id":"acct","members":{"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"}},
             "types":{"overseer":{"id":"overseer","arity":"group","directional":true,"is_symmetric":false,
               "transitive":true,"exclusive":false,"priority":10,"template":"overseer",
               "ends":{"from":["member"],"to":["member","group"]},"effects":{"listed":"forward"}}},
             "relations":[
               {"id":"r1","type_id":"overseer","ends":[
                 {"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}]},
               {"id":"r2","type_id":"overseer","until_at":500,"ends":[
                 {"role":"from","kind":"member","id":"b"},{"role":"to","kind":"member","id":"c"}]}]}
            """.trimIndent(),
        )
        val dto = resolve(cfg, JSONObject().put("at", 100).put("chats", JSONObject()))
        assertEquals(
            normalized(jv("""[
              {"from":"a","to":"b","relation":"r1","reltype":"overseer","kind":"direct","transitive":true},
              {"from":"b","to":"c","relation":"r2","reltype":"overseer","kind":"direct","transitive":true}]""")),
            normalized(dto.get("listed")),
        )
        assertEquals(normalized(jv("[]")), normalized(dto.get("dualGroups")))
        assertEquals(normalized(jv("500")), normalized(dto.get("nextExpiryMs")))
        val boundary = resolve(cfg, JSONObject().put("at", 500).put("chats", JSONObject()))
        assertEquals(null, normalized(boundary.get("nextExpiryMs")))
    }

    @Test
    fun next_expiry_follows_time_rules_and_relation_windows() {
        val timed = cfgOf("""{"account_id":"acct","time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[300,0]],"covered_until":600}}""")
        for ((at, want) in listOf(100 to "300", 300 to "600", 600 to "null")) {
            val dto = resolve(timed, JSONObject().put("at", at).put("chats", JSONObject()))
            assertEquals("at $at", normalized(jv(want)), normalized(dto.get("nextExpiryMs")))
        }
        val windowed = cfgOf(
            """
            {"account_id":"acct","members":{"a":{"id":"a"},"b":{"id":"b"}},
             "types":{"pal":{"id":"pal","directional":false}},
             "relations":[{"id":"r","type_id":"pal","since_at":250,"ends":[
               {"role":"peer","kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}]}]}
            """.trimIndent(),
        )
        val dto = resolve(windowed, JSONObject().put("at", 100).put("chats", JSONObject()))
        assertEquals(normalized(jv("250")), normalized(dto.get("nextExpiryMs")))
    }

    @Test
    fun dual_groups_come_from_the_same_display_pass_and_are_not_in_counted_json() {
        val dualId = stableId("acct", "reltype:dual")
        val cfg = cfgOf(
            """
            {"account_id":"acct","members":{"a":{"id":"a"},"b":{"id":"b"}},
             "types":{"$dualId":{"id":"$dualId","arity":"group","directional":false,"is_symmetric":true,
               "exclusive":false,"priority":25,"template":"dual","ends":{"peer":["member"]},
               "effects":{"one_shown":{"scopes":["fronts","lists","others"]}}}},
             "relations":[{"id":"r","type_id":"$dualId","ends":[
               {"role":"peer","kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}]}]}
            """.trimIndent(),
        )
        val presence = JSONObject(
            """
            {"layers":{},"fronts":{"acct":{"id":"acct","name":"Body","own":[
              {"subject_type":"member","subject_id":"a","layer_id":"front","is_primary":false},
              {"subject_type":"member","subject_id":"b","layer_id":"front","is_primary":true}],
              "authorship_layers":null,"notification_layers":null}}}
            """.trimIndent(),
        )
        val dto = resolve(cfg, JSONObject().put("at", 10).put("presence", presence).put("chats", JSONObject()))
        assertEquals(
            normalized(jv("""[{"rows":["r"],"members":["a","b"]}]""")), normalized(dto.get("dualGroups")),
        )
        assertEquals(normalized(jv("""["a"]""")), normalized(dto.get("hiddenLists")))
        assertEquals(normalized(jv("""{"acct":["a"]}""")), normalized(dto.get("hiddenFronts")))
        val counted = dto.getJSONObject("counted")
        assertEquals(normalized(jv("""["a"]""")), normalized(counted.get("hidden_lists")))
        assertEquals(normalized(jv("""{"acct":["a"]}""")), normalized(counted.get("hidden_fronts")))
        assertFalse(counted.has("dualGroups"))
        assertFalse(counted.has("dual_groups"))
        assertEquals(normalized(counted.get("shown")), normalized(dto.get("shown")))
    }

    @Test
    fun resolver_queries_distinguish_absent_null_empty_and_fail_closed() {
        val cfg = cfgOf("""{"account_id":"acct","members":{"a":{"id":"a"},"b":{"id":"b"}}}""")
        val chats = JSONObject(
            """
            {"open":{"id":"open","kind":"text","space":"shared"},
             "bad":{"id":"bad","kind":"text","space":"internal","listed":null}}
            """.trimIndent(),
        )
        fun ask(query: JSONObject): JSONObject =
            resolve(cfg, JSONObject().put("at", 100).put("chats", chats).put("query", query))
        val noQuery = resolve(cfg, JSONObject().put("at", 100).put("chats", chats))
        val empty = ask(JSONObject())
        for (key in listOf("chatAccess", "maySpeak", "side", "profilePosts", "audience")) {
            assertEquals("no query $key", null, normalized(noQuery.get(key)))
            assertEquals("empty query $key", null, normalized(empty.get(key)))
        }
        val chatOnly = ask(JSONObject().put("channel", "open"))
        assertEquals(true, chatOnly.getJSONObject("chatAccess").getBoolean("visible"))
        assertEquals(null, normalized(chatOnly.get("maySpeak")))
        assertEquals(null, normalized(chatOnly.get("profilePosts")))

        val full = ask(JSONObject().put("channel", "open").put("member", "a"))
        assertEquals(true, full.getJSONObject("chatAccess").getBoolean("visible"))
        assertEquals(true, full.getBoolean("maySpeak"))
        assertEquals(normalized(jv("""["a"]""")), normalized(full.get("profilePosts")))
        assertEquals(null, normalized(full.get("side")))
        assertEquals(null, normalized(full.get("audience")))

        for (missing in listOf("ghost", "")) {
            val r = ask(JSONObject().put("channel", "open").put("member", missing))
            assertEquals(false, r.getBoolean("maySpeak"))
            assertEquals(normalized(jv("[]")), normalized(r.get("profilePosts")))
        }
        val bad = ask(JSONObject().put("channel", "bad").put("member", "a"))
        assertEquals(false, bad.getJSONObject("chatAccess").getBoolean("visible"))
        assertEquals(false, bad.getBoolean("maySpeak"))

        assertEquals(normalized(jv("[]")), normalized(ask(JSONObject().put("speakers", JSONArray())).get("side")))
        val speakers = ask(JSONObject().put("speakers", JSONArray().put("a").put("ghost")))
        assertEquals(normalized(jv("""["a"]""")), normalized(speakers.get("side")))
        assertEquals(normalized(jv(""" "any" """.trim())), normalized(ask(JSONObject().put("listed", JSONObject.NULL)).get("audience")))
        assertEquals(normalized(jv("""{"only":[]}""")), normalized(ask(JSONObject().put("listed", JSONArray())).get("audience")))
        assertEquals(
            normalized(jv("""{"only":["a"]}""")),
            normalized(ask(JSONObject().put("listed", JSONArray().put("a"))).get("audience")),
        )
        assertEquals(
            normalized(jv("""{"only":[]}""")),
            normalized(ask(JSONObject().put("listed", JSONArray().put("ghost"))).get("audience")),
        )
        assertEquals(null, normalized(ask(JSONObject().put("member", "a")).get("maySpeak")))
        assertEquals(null, normalized(ask(JSONObject().put("channel", "open")).get("maySpeak")))
        expectError("listed not array/null") { ask(JSONObject().put("listed", "all")) }
        expectError("speakers not array") { ask(JSONObject().put("speakers", "a")) }
        expectError("channel not string") { ask(JSONObject().put("channel", 5)) }
    }

    @Test
    fun malformed_and_missing_cfg_or_presence_fail_closed() {
        expectError("invalid cfg JSON") { identityResolve("{", "{}") }
        expectError("empty cfg object") { identityResolve("{}", "{}") }
        expectError("both config and projection") {
            identityResolve("""{"config":{"account_id":"acct"},"projection":{}}""", "{}")
        }
        expectError("bare config object") { identityResolve("""{"account_id":"acct"}""", "{}") }
        expectError("projection without account") { identityResolve("""{"projection":{}}""", "{}") }
        expectError("projection with empty account") {
            identityResolve("""{"projection":{},"account":""}""", "{}")
        }
        expectError("Current presence shape") {
            identityResolve(
                """{"config":{"account_id":"acct"}}""",
                """{"presence":{"system":{},"resolved":{}}}""",
            )
        }
        val dto = JSONTokener(
            identityResolve("""{"config":{"account_id":"acct"}}""", """{"at":0}"""),
        ).nextValue() as JSONObject
        assertEquals(null, normalized(dto.get("chatAccess")))
        assertEquals(null, normalized(dto.get("maySpeak")))
    }

    @Test
    fun projection_path_matches_the_config_path() {
        val config = JSONObject(
            """
            {"account_id":"acct","members":{"a":{"id":"a"},"b":{"id":"b"}},
             "types":{"overseer":{"id":"overseer","arity":"group","directional":true,"is_symmetric":false,
               "reciprocal":false,"transitive":true,"exclusive":false,"priority":10,"template":"overseer",
               "ends":{"from":["member"],"to":["member","group"]},
               "effects":{"see":"forward","listed":"forward","see_messages":"off","one_shown":"off",
                 "present":"off","inseparable":false,"act":"off","side":"off","shown":"off","posts":"off"}}},
             "relations":[{"id":"r1","type_id":"overseer","ends":[
               {"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}]}]}
            """.trimIndent(),
        )
        val typeFields = JSONObject(
            """
            {"template":"overseer","arity":"group","directional":true,"is_symmetric":false,"reciprocal":false,
             "transitive":true,"exclusive":false,"priority":10,"ends":{"from":["member"],"to":["member","group"]},
             "see":"forward","listed":"forward","see_messages":"off","one_shown":"off","present":"off",
             "inseparable":false,"act":"off","side":"off","shown":"off","posts":"off"}
            """.trimIndent(),
        )
        val system = JSONObject("""{"layers":{},"fronts":{}}""")
        val projection = JSONObject(
            JSONObject()
                .put(
                    "rows",
                    JSONObject()
                        .put(
                            "member",
                            JSONObject().put("a", JSONObject().put("exists", true).put("fields", JSONObject()))
                                .put("b", JSONObject().put("exists", true).put("fields", JSONObject())),
                        )
                        .put(
                            "relationship_type",
                            JSONObject().put(
                                "overseer",
                                JSONObject().put("exists", true).put("fields", typeFields),
                            ),
                        )
                        .put(
                            "relationship",
                            JSONObject().put(
                                "r1",
                                JSONObject().put("exists", true).put(
                                    "fields",
                                    JSONObject().put("type_id", "overseer").put("form", "v2").put(
                                        "ends",
                                        JSONArray()
                                            .put(JSONObject().put("role", "from").put("kind", "member").put("id", "a"))
                                            .put(JSONObject().put("role", "to").put("kind", "member").put("id", "b")),
                                    ),
                                ),
                            ),
                        ),
                )
                .put("sets", JSONObject())
                .put("fronts", JSONObject())
                .put(
                    "front_systems",
                    JSONObject().put("acct", JSONObject().put("system", system)),
                )
                .toString(),
        )
        val hostPresence = projection.getJSONObject("front_systems").getJSONObject("acct").get("system")
        val fromConfig = resolve(
            JSONObject().put("config", config),
            JSONObject().put("at", 100).put("presence", system).put("chats", JSONObject()),
        )
        val fromProjection = resolve(
            JSONObject().put("projection", projection).put("account", "acct"),
            JSONObject().put("at", 100).put("presence", hostPresence).put("chats", JSONObject()),
        )
        assertEquals(normalized(fromConfig), normalized(fromProjection))
    }

    @Test
    fun relation_templates_expose_all_four_d540_templates_without_duality() {
        val templates = JSONObject(relationTemplates("acct"))
        val keys = templates.keys().asSequence().sorted().toList()
        assertEquals(listOf("contains", "dual", "equivalent", "overseer"), keys)
        assertFalse(templates.has("duality"))
        assertEquals(
            normalized(JSONObject(dualTemplate("acct"))),
            normalized(templates.getJSONObject("dual")),
        )
        val priorities = mapOf("dual" to 25, "equivalent" to 30, "overseer" to 10, "contains" to 0)
        for ((name, priority) in priorities) {
            val entry = templates.getJSONObject(name)
            assertEquals(stableId("acct", "reltype:$name"), entry.getString("id"))
            val patches = entry.getJSONArray("patches")
            assertEquals(2, patches.length())
            val v2 = patches.getJSONObject(1)
            assertEquals(name, v2.getString("template"))
            assertEquals(priority, v2.getInt("priority"))
        }
        val dual = templates.getJSONObject("dual").getJSONArray("patches").getJSONObject(1)
        assertEquals(
            normalized(jv("""{"scopes":["fronts","lists","others"]}""")),
            normalized(dual.get("one_shown")),
        )
        assertEquals(
            normalized(jv("""{"mentions":"both","reading":"both","chat_alerts":"both","access":"both","authorship":"off"}""")),
            normalized(dual.get("present")),
        )
        assertEquals("both", dual.getString("see"))
        assertEquals(false, dual.getBoolean("inseparable"))
        assertEquals("off", dual.getString("listed"))
        assertEquals("off", dual.getString("see_messages"))
        val eq = templates.getJSONObject("equivalent").getJSONArray("patches").getJSONObject(1)
        assertEquals(true, eq.getBoolean("transitive"))
        assertEquals(true, eq.getBoolean("inseparable"))
        val eqPresent = eq.getJSONObject("present")
        for (purpose in listOf("authorship", "mentions", "reading", "chat_alerts", "access")) {
            assertEquals("both", eqPresent.getString(purpose))
        }
        val ov = templates.getJSONObject("overseer").getJSONArray("patches").getJSONObject(1)
        assertEquals(true, ov.getBoolean("directional"))
        assertEquals("forward", ov.getString("listed"))
        assertEquals("forward", ov.getString("see"))
        assertEquals("off", ov.getString("act"))
        val ct = templates.getJSONObject("contains").getJSONArray("patches").getJSONObject(1)
        assertEquals("pair", ct.getString("arity"))
        assertEquals(true, ct.getBoolean("directional"))
        assertEquals(true, ct.getBoolean("transitive"))
        assertEquals("from", ct.getString("exclusive"))
        assertEquals("back", ct.getString("see"))
        assertEquals("back", ct.getString("act"))
        assertEquals("back", ct.getString("side"))
        assertEquals("forward", ct.getString("posts"))
        val other = JSONObject(relationTemplates("other"))
        assertTrue(other.getJSONObject("dual").getString("id") != templates.getJSONObject("dual").getString("id"))
    }

    @Test
    fun needs_for_ops_uses_prefix_context_and_explicit_enabled_caps() {
        val account = "0190a000-0000-7000-8000-00000000acc1"
        val containsTy = stableId(account, "reltype:contains")
        val legacyRow = stableId(account, "contains:m1")
        fun op(id: String, kind: String, entity: String?, v: Int, t: Int, payload: JSONObject): JSONObject {
            val o = JSONObject()
            o.put("id", id)
            o.put("kind", kind)
            o.put("v", v)
            o.put("scope", "account:$account")
            o.put("hlc", String.format(Locale.ROOT, "%012x-0000-00000001", t))
            o.put("device_at", t)
            o.put("payload", payload)
            if (entity != null) o.put("entity_id", entity)
            return o
        }
        fun arr(vararg values: Any?): JSONArray {
            val a = JSONArray()
            for (v in values) a.put(v)
            return a
        }
        fun run(prefix: JSONArray, ops: JSONArray, caps: JSONArray): JSONArray =
            JSONTokener(needsForOps(prefix.toString(), ops.toString(), caps.toString())).nextValue() as JSONArray
        val all = arr("seal1", "ident1", "ident2", "ident4")
        val create = op(
            "0190a000-0000-7000-8000-000000000001", "relationship.set", legacyRow, 2, 1000,
            JSONObject(
                """
                {"form":"v2","type_id":"$containsTy","ends":[
                  {"role":"from","kind":"member","id":"m1"},{"role":"to","kind":"group","id":"g1"}]}
                """.trimIndent(),
            ),
        )
        val sparse = op(
            "0190a000-0000-7000-8000-000000000002", "relationship.set", legacyRow, 2, 1010,
            JSONObject("""{"form":"v2","see":"forward"}"""),
        )
        assertEquals(normalized(jv("""["ident1"]""")), normalized(run(arr(create), arr(sparse), all)))
        assertEquals(normalized(jv("""["ident4"]""")), normalized(run(arr(), arr(sparse), all)))
        assertEquals(normalized(jv("""["ident1"]""")), normalized(run(arr(), arr(sparse, create), all)))
        assertEquals(normalized(jv("[]")), normalized(run(arr(create), arr(sparse), arr())))
        val dual = JSONObject(dualTemplate(account))
        val patches = dual.getJSONArray("patches")
        val dual1 = op(
            "0190a000-0000-7000-8000-000000000011", "reltype.set", dual.getString("id"), 1, 1060,
            patches.getJSONObject(0),
        )
        val dual2 = op(
            "0190a000-0000-7000-8000-000000000012", "reltype.set", dual.getString("id"), 2, 1061,
            patches.getJSONObject(1),
        )
        assertEquals(
            normalized(jv("""["ident4"]""")),
            normalized(run(arr(), arr(dual1, dual2), arr("ident4"))),
        )
        assertEquals(
            normalized(jv("[]")),
            normalized(run(arr(), arr(dual1, dual2), arr("seal1", "ident2"))),
        )
        val limit = op(
            "0190a000-0000-7000-8000-000000000013", "pref.set", null, 1, 1070,
            JSONObject("""{"device":"","key":"identity.limit","value":4}"""),
        )
        assertEquals(
            normalized(jv("""["ident1"]""")),
            normalized(run(arr(), arr(limit), arr("ident1", "ident4"))),
        )
        assertEquals(normalized(jv("[]")), normalized(run(arr(), arr(limit), arr())))
        assertEquals(normalized(jv("[]")), normalized(run(arr(), arr(), all)))
        expectError("malformed prefix") { needsForOps("not json", "[]", "[]") }
        expectError("malformed ops") { needsForOps("[]", "not json", "[]") }
        expectError("malformed enabled caps") { needsForOps("[]", "[]", "\"ident4\"") }
    }
}
