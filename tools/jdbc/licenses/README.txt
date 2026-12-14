Rustable JDBC dependencies

Oracle JDBC Thin 23.26.4.0.0 (ojdbc11)
https://www.oracle.com/database/technologies/appdev/jdbc-downloads.html
The build extracts META-INF/license.txt from the unmodified driver JAR.

Dameng DmJdbcDriver11 8.1.5.45
https://repo.maven.apache.org/maven2/com/dameng/DmJdbcDriver11/8.1.5.45/
The build reproduces META-INF/license.txt from the unmodified driver JAR
under Dameng/ alongside the distribution.

Vertica JDBC 25.3.0-0
https://www.vertica.com/download/vertica/client-drivers/
Vertica Client License Agreement:
https://www.vertica.com/wp-content/uploads/2024/02/Vertica-Client-License-Agreement_Feb2023.pdf
The driver is redistributed unchanged. Its license is proprietary and distinct
from Rustable's license. The pinned Maven POM names the agreement above.

Gson 2.15.0, Apache License 2.0
https://github.com/google/gson
Gson-LICENSE.txt comes from the gson-parent-2.15.0 release tag. The build also
retains any shaded bridge license and notice files.

Eclipse Temurin Java 21
https://adoptium.net/temurin/releases/
The private jlink runtime retains module-specific notices in runtime/legal.
The build includes Java-release.txt identifying the actual runtime distribution.
