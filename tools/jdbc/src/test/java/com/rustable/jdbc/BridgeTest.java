package com.rustable.jdbc;
import com.google.gson.*;
import org.junit.jupiter.api.Test;
import java.io.*;
import java.lang.reflect.*;
import java.sql.*;
import java.util.*;
import static org.junit.jupiter.api.Assertions.*;
final class BridgeTest {
    @Test void damengPinsLoopbackAndRejectsUnsupportedTransport() throws SQLException {
        assertEquals("jdbc:dm://127.0.0.1:5236",Bridge.damengUrl("localhost",5236,"",false));
        assertThrows(SQLException.class,()->Bridge.damengUrl("remote.example",5236,"",false));
        assertThrows(SQLException.class,()->Bridge.damengUrl("127.0.0.1",5236,"",true));
        assertThrows(SQLException.class,()->Bridge.damengUrl("127.0.0.1",5236,"db",false));
    }
    @Test void rejectsOversizedFramesBeforeReadingPayload(){assertThrows(IOException.class,()->Bridge.readFrame(new DataInputStream(new ByteArrayInputStream(new byte[]{127,-1,-1,-1}))));}
    @Test void boundedTextDoesNotSilentlyTruncate(){assertThrows(SQLException.class,()->Bridge.boundedText(new StringReader("secret large value"),8));}
    @Test void safeQueriesUseServerReadOnlyTransactionAndAlwaysCleanUp()throws Exception {
        for(String engine:List.of("Oracle","Vertica","Dameng")) checkReadOnly(engine);
    }
    void checkReadOnly(String engine)throws Exception {
        List<String> calls=new ArrayList<>();Bridge bridge=new Bridge();bridge.engine=engine;
        Statement statement=(Statement)Proxy.newProxyInstance(getClass().getClassLoader(),new Class[]{Statement.class},(proxy,method,args)->{
            if(method.getName().equals("execute")){calls.add(args[0].toString());return false;}
            if(method.getName().equals("getLargeUpdateCount"))return 0L;
            return defaultValue(method.getReturnType());
        });
        bridge.connection=(Connection)Proxy.newProxyInstance(getClass().getClassLoader(),new Class[]{Connection.class},(proxy,method,args)->{
            if(method.getName().equals("createStatement"))return statement;
            if(method.getName().equals("setAutoCommit"))calls.add("auto:"+args[0]);
            if(method.getName().equals("rollback"))calls.add("rollback");
            return defaultValue(method.getReturnType());
        });
        JsonObject query=JsonParser.parseString("{\"sql\":\"SELECT 1\",\"safe\":true,\"limit\":500}").getAsJsonObject();bridge.execute(query);
        assertEquals(List.of("auto:false","SET TRANSACTION READ ONLY","SELECT 1","rollback","auto:true"),calls);
        bridge.owner.shutdownNow();
    }
    @Test void verticaPinsStringsOnlyDuringConnectionSetup() throws Exception {
        List<String> calls=new ArrayList<>();Bridge bridge=new Bridge();bridge.engine="Vertica";
        Statement statement=(Statement)Proxy.newProxyInstance(getClass().getClassLoader(),new Class[]{Statement.class},(proxy,method,args)->{
            if(method.getName().equals("execute")){calls.add(args[0].toString());return false;}
            return defaultValue(method.getReturnType());
        });
        bridge.connection=(Connection)Proxy.newProxyInstance(getClass().getClassLoader(),new Class[]{Connection.class},(proxy,method,args)->method.getName().equals("createStatement")?statement:defaultValue(method.getReturnType()));
        bridge.configureSession();
        assertEquals(List.of("SET STANDARD_CONFORMING_STRINGS TO ON"),calls);
        bridge.engine="Oracle";bridge.configureSession();assertEquals(1,calls.size());bridge.owner.shutdownNow();
    }
    @Test void cancellationBeforeOwnerDispatchIsNotLost() {
        Bridge bridge=new Bridge();bridge.cancel(7);
        assertFalse(bridge.beginRequest(7));
        assertTrue(bridge.beginRequest(8));
        bridge.cancel(7);assertFalse(bridge.cancelled.get(), "stale cancellation must not affect a newer operation");
        bridge.owner.shutdownNow();
    }
    static Object defaultValue(Class<?> type){if(type==boolean.class)return false;if(type==int.class)return 0;if(type==long.class)return 0L;return null;}
}
