package com.rustable.jdbc;

import com.google.gson.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.sql.*;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;

/** One connection, one SQL owner, length-prefixed UTF-8 JSON, no stdout logging. */
public final class Bridge {
    static final int REQUEST_LIMIT=1024*1024, RESPONSE_LIMIT=16*1024*1024, VALUE_BUDGET=8*1024*1024;
    static final Gson JSON=new GsonBuilder().disableHtmlEscaping().serializeNulls().create();
    final DataInputStream input=new DataInputStream(new BufferedInputStream(System.in));
    final DataOutputStream output=new DataOutputStream(new BufferedOutputStream(System.out));
    final ThreadPoolExecutor owner=new ThreadPoolExecutor(1,1,0,TimeUnit.SECONDS,new ArrayBlockingQueue<>(1));
    final AtomicReference<Statement> current=new AtomicReference<>();
    final AtomicLong currentId=new AtomicLong(-1);
    final AtomicLong cancelledId=new AtomicLong(-1);
    final AtomicBoolean cancelRunning=new AtomicBoolean();
    final AtomicBoolean cancelled=new AtomicBoolean();
    Connection connection;String engine;boolean broken=false;String password="";
    public static void main(String[] args)throws Exception {new Bridge().serve();}
    void serve()throws Exception {
        try {
            while(true){JsonObject request=readFrame(input);if(request==null)break;long id=request.get("id").getAsLong();String operation=request.get("op").getAsString();
                if(operation.equals("cancel")){cancel(id);continue;}
                try{owner.execute(()->handle(id,operation,request));}catch(RejectedExecutionException busy){sendError(id,"JDBC worker is busy",false);}
            }
        } finally {owner.shutdownNow();try{if(connection!=null)connection.close();}catch(SQLException ignored){} }
    }
    static JsonObject readFrame(DataInputStream input)throws IOException {
        int length;try{length=input.readInt();}catch(EOFException end){return null;}
        if(length<1||length>REQUEST_LIMIT)throw new IOException("Invalid request size");
        byte[] bytes=input.readNBytes(length);if(bytes.length!=length)throw new EOFException("Incomplete frame");
        try{return JsonParser.parseString(new String(bytes,StandardCharsets.UTF_8)).getAsJsonObject();}catch(RuntimeException invalid){throw new IOException("Invalid request JSON");}finally{Arrays.fill(bytes,(byte)0);}
    }
    void handle(long id,String operation,JsonObject request){
        boolean startAllowed=beginRequest(id);
        try{
            if(!startAllowed)throw new SQLException("Cancelled before JDBC operation", "57014");
            if(operation.equals("connect")){connect(request);JsonObject response=new JsonObject();response.addProperty("connected",true);send(id,response);}
            else if(operation.equals("execute")){if(connection==null||broken)throw new SQLException("Reconnect before executing queries");send(id,execute(request));}
            else throw new SQLException("Unsupported JDBC operation");
        }catch(Throwable error){boolean uncertain=broken||(cancelled.get()&&request.has("safe")&&!request.get("safe").getAsBoolean())||error instanceof SQLRecoverableException||error instanceof SQLTransientConnectionException||error instanceof IOException
                ||("Dameng".equals(engine) && error instanceof SQLException sql && sql.getSQLState()!=null && sql.getSQLState().startsWith("08"));
            if(uncertain)broken=true;
            String detail=error instanceof SQLException sql?"JDBC SQLState "+sql.getSQLState()+" / code "+sql.getErrorCode()+": "+safeMessage(sql.getMessage()):"JDBC operation failed: "+error.getClass().getSimpleName();
            sendError(id,detail,uncertain);
        }finally{current.set(null);long deadline=System.nanoTime()+TimeUnit.SECONDS.toNanos(2);while(cancelRunning.get()&&System.nanoTime()<deadline){try{Thread.sleep(10);}catch(InterruptedException ignored){break;}}if(cancelRunning.get())System.exit(3);currentId.compareAndSet(id,-1);}
    }
    String safeMessage(String text){if(text==null)return "No server detail";if(!password.isEmpty())text=text.replace(password,"[redacted]");return text.length()>2048?text.substring(0,2048):text;}
    void connect(JsonObject request)throws Exception {
        if(connection!=null)throw new SQLException("Already connected");JsonObject settings=request.getAsJsonObject("settings");engine=settings.get("engine").getAsString();password=request.get("password").getAsString();
        String host=settings.get("host").getAsString();int port=settings.get("port").getAsInt();String database=settings.get("database").getAsString();boolean tls=settings.get("tls").getAsBoolean();
        if(!Set.of("Oracle","Dameng","Vertica").contains(engine))throw new SQLException("Unknown JDBC engine");
        if(host.contains(":")&&!host.startsWith("["))host="["+host+"]";
        Properties props=new Properties();props.setProperty("user",settings.get("username").getAsString());props.setProperty("password",password);
        String url;
        if(engine.equals("Oracle")){
            Class.forName("oracle.jdbc.OracleDriver");
            url="jdbc:oracle:thin:@"+(tls?"tcps":"tcp")+"://"+host+":"+port+"/"+database;
            props.setProperty("oracle.net.ssl_server_dn_match","true");props.setProperty("oracle.net.CONNECT_TIMEOUT","8000");props.setProperty("oracle.jdbc.ReadTimeout","30000");props.setProperty("oracle.jdbc.defaultRowPrefetch","500");
        }else if(engine.equals("Dameng")){
            url=damengUrl(host,port,database,tls);
            Class.forName("dm.jdbc.driver.DmDriver");
            props.setProperty("connectTimeout","8000");
            props.setProperty("socketTimeout","30000");
            props.setProperty("doSwitch","false");
        }else{
            Class.forName("com.vertica.jdbc.Driver");url="jdbc:vertica://"+host+":"+port+"/"+database;
            props.setProperty("TLSmode",tls?"verify-full":"disable");props.setProperty("LoginTimeout","8");props.setProperty("LoginNetworkTimeout","8");props.setProperty("NetworkTimeout","30000");props.setProperty("ResultBufferSize","16777216");
        }
        DriverManager.setLoginTimeout(8);connection=DriverManager.getConnection(url,props);props.remove("password");connection.setAutoCommit(true);
        configureSession();
        // Query timeout below is the primary deadline; vendor network deadlines also bound broken peers.
    }
    static String damengUrl(String host,int port,String database,boolean tls) throws SQLException {
        // DM SSL negotiation alone does not establish verified server identity.
        if(tls || !Set.of("localhost","127.0.0.1").contains(host) || port<1 || port>65535 || !database.isEmpty())
            throw new SQLException("Dameng DM8 requires a local endpoint without TLS or database name");
        return "jdbc:dm://127.0.0.1:"+port;
    }
    void configureSession() throws SQLException {
        // Pin once at connect to match Rust's statement scanner even if database defaults differ.
        if(engine.equals("Vertica")){
            try(Statement setup=connection.createStatement()){
                current.set(setup);setup.setQueryTimeout(25);
                setup.execute("SET STANDARD_CONFORMING_STRINGS TO ON");
            }finally{current.set(null);}
        }
    }
    JsonObject execute(JsonObject request)throws Exception {
        String sql=request.get("sql").getAsString();boolean safe=request.get("safe").getAsBoolean();
        int maximum=Math.max(1,Math.min(5000,request.get("limit").getAsInt()));
        JsonObject result=new JsonObject();JsonArray columns=new JsonArray(),types=new JsonArray(),rows=new JsonArray();result.add("columns",columns);result.add("types",types);result.add("rows",rows);result.addProperty("affected",0);result.addProperty("truncated",false);
        boolean readTransaction=false;
        try{
            if(safe){connection.setAutoCommit(false);readTransaction=true;try(Statement setup=connection.createStatement()){current.set(setup);setup.setQueryTimeout(25);setup.execute("SET TRANSACTION READ ONLY");}}
            if(cancelled.get())throw new SQLException("Query cancelled", "57014");
            try(Statement statement=connection.createStatement()){
                current.set(statement);statement.setQueryTimeout(25);statement.setFetchSize(500);statement.setMaxRows(maximum+1);
                boolean hasRows=statement.execute(sql);
                if(hasRows){try(ResultSet values=statement.getResultSet()){
                    ResultSetMetaData metadata=values.getMetaData();int count=metadata.getColumnCount();if(count>4096)throw new SQLException("Result exceeds 4,096 columns");
                    for(int column=1;column<=count;column++){columns.add(metadata.getColumnLabel(column));types.add(metadata.getColumnTypeName(column));}
                    int remaining=VALUE_BUDGET;
                    while(values.next()){
                        if(cancelled.get())throw new SQLException("Query cancelled", "57014");
                        if(rows.size()>=maximum){result.addProperty("truncated",true);break;}
                        JsonArray row=new JsonArray();for(int column=1;column<=count;column++){
                            int type=metadata.getColumnType(column);String value;
                            if(type==Types.BINARY||type==Types.VARBINARY||type==Types.LONGVARBINARY||type==Types.BLOB){try(InputStream stream=values.getBinaryStream(column)){if(stream==null)value=null;else{byte[] bytes=stream.readNBytes(Math.max(0,remaining/2)+1);if(bytes.length>remaining/2)throw new SQLException("Result exceeds 8 MiB; select fewer columns or rows");value=HexFormat.of().formatHex(bytes);}}}
                            // Oracle proprietary TIMESTAMPTZ/TIMESTAMPLTZ are not streamable.
                            // getString preserves their zone/value without opaque vendor objects.
                            else if((engine.equals("Oracle") && (type == -101 || type == -102)) || Set.of(Types.INTEGER,Types.SMALLINT,Types.TINYINT,Types.BIGINT,Types.FLOAT,Types.REAL,Types.DOUBLE,Types.NUMERIC,Types.DECIMAL,Types.BOOLEAN,Types.BIT,Types.DATE,Types.TIME,Types.TIMESTAMP,Types.TIME_WITH_TIMEZONE,Types.TIMESTAMP_WITH_TIMEZONE).contains(type)){value=values.getString(column);}
                            else{try(Reader reader=values.getCharacterStream(column)){value=reader==null?null:boundedText(reader,remaining);}}
                            if(value==null)row.add(JsonNull.INSTANCE);else{remaining-=value.length()*2;if(remaining<0)throw new SQLException("Result exceeds 8 MiB; narrow the query");row.add(value);}
                        }rows.add(row);
                    }
                }}else result.addProperty("affected",Math.max(0,statement.getLargeUpdateCount()));
            }
            return result;
        }finally{
            current.set(null);
            if(readTransaction){try{connection.rollback();connection.setAutoCommit(true);}catch(SQLException failed){broken=true;throw failed;}}
        }
    }
    static String boundedText(Reader input,int budget)throws IOException,SQLException{StringBuilder result=new StringBuilder();char[] chunk=new char[4096];int n;while((n=input.read(chunk))!=-1){if((long)(result.length()+n)*2>budget)throw new SQLException("Result exceeds 8 MiB; narrow the query");result.append(chunk,0,n);}return result.toString();}
    boolean beginRequest(long id){cancelled.set(false);currentId.set(id);if(cancelledId.get()==id)cancelled.set(true);return !cancelled.get();}
    void cancel(long id){cancelledId.set(id);if(currentId.get()!=id)return;cancelled.set(true);if(!cancelRunning.compareAndSet(false,true))return;Thread.startVirtualThread(()->{try{Statement statement=current.get();if(currentId.get()==id&&statement!=null)statement.cancel();}catch(SQLException ignored){}finally{cancelRunning.set(false);}});}
    synchronized void send(long id,JsonObject response)throws IOException{response.addProperty("id",id);BoundedOutput bytes=new BoundedOutput(RESPONSE_LIMIT);try(Writer writer=new OutputStreamWriter(bytes,StandardCharsets.UTF_8)){JSON.toJson(response,writer);}output.writeInt(bytes.size());bytes.writeTo(output);output.flush();}
    void sendError(long id,String message,boolean uncertain){JsonObject error=new JsonObject();error.addProperty("error",message);error.addProperty("uncertain",uncertain);try{send(id,error);}catch(IOException ignored){System.exit(2);}}
    static final class BoundedOutput extends ByteArrayOutputStream{final int maximum;BoundedOutput(int maximum){this.maximum=maximum;}public synchronized void write(byte[] bytes,int offset,int count){if((long)size()+count>maximum)throw new IllegalStateException("Response exceeds frame budget");super.write(bytes,offset,count);}public synchronized void write(int value){if(size()>=maximum)throw new IllegalStateException("Response exceeds frame budget");super.write(value);}}
}
